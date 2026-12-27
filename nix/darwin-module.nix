{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.barman;
  inherit (cfg) settings;
  primaryUser = config.system.primaryUser;
  home = config.users.users.${primaryUser}.home;
  logDir = dirOf settings.logFile;
  configDir = dirOf settings.configFile;
  barmanPath = lib.makeBinPath [
    cfg.package
    pkgs.git
  ];
  appExecutable = "${cfg.package}/Applications/Barman.app/Contents/MacOS/barman";
  tomlFormat = pkgs.formats.toml { };
  seedDefaults =
    if settings.defaults == { } && settings.displays == "all" then
      { }
    else
      settings.defaults
      // {
        bar = (settings.defaults.bar or { }) // {
          displays = settings.displays;
        };
      };
  seed = if seedDefaults == { } then null else tomlFormat.generate "barman-default.toml" seedDefaults;
in
{
  options.services.barman = {
    enable = lib.mkEnableOption "Barman macOS status bar";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "barman.packages.\${system}.default";
      description = "Barman package to install and run.";
    };

    settings = {
      configFile = lib.mkOption {
        type = lib.types.str;
        default = "${home}/.config/barman/config.toml";
        description = "Path to the Barman TOML configuration file.";
      };

      logFile = lib.mkOption {
        type = lib.types.str;
        default = "${home}/Library/Logs/Barman/barman.log";
        description = "Standard output and error log consumed by launchd.";
      };

      defaults = lib.mkOption {
        type = tomlFormat.type;
        default = { };
        description = ''
          TOML defaults installed as default.toml beside configFile. Barman
          merges its user config.toml over this file; CLI changes continue to
          edit config.toml and are not overwritten by this seed.
        '';
      };

      displays = lib.mkOption {
        type = lib.types.enum [
          "all"
          "active"
        ];
        default = "all";
        description = ''
          Which displays receive the bar: "all" connected displays or only the
          "active" display containing the key window. Written as bar.displays
          into the generated defaults layer when a seed is emitted; this option
          takes precedence over defaults.bar.displays. Defaults to "all".
        '';
      };

      updatePlugins = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Run `barman plugin update` during activation after the LaunchAgent has
          restarted, so Git plugins move to their latest upstream revisions on
          rebuild. The command runs as the primary user and waits for the new
          host when launchd started it. A failed update warns and leaves the
          rebuild successful and existing pins intact; when no host is loaded,
          the update runs offline. Disabled by default.
        '';
      };
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [
      cfg.package
      pkgs.git
    ];

    launchd.user.agents.barman = {
      path = [ config.environment.systemPath ];
      serviceConfig = {
        Label = "com.barman.agent";
        ProgramArguments = [
          appExecutable
          "server"
          "run"
          "--config"
          settings.configFile
        ];
        RunAtLoad = true;
        KeepAlive = true;
        ThrottleInterval = 1;
        WorkingDirectory = home;
        StandardOutPath = settings.logFile;
        StandardErrorPath = settings.logFile;
      };
    };

    system.activationScripts.preActivation.text = lib.mkAfter ''
      if [ ! -d ${lib.escapeShellArg logDir} ]; then
        /usr/bin/install -d -o ${lib.escapeShellArg primaryUser} -m 0755 ${lib.escapeShellArg logDir}
      fi
      if [ ! -d ${lib.escapeShellArg configDir} ]; then
        /usr/bin/install -d -o ${lib.escapeShellArg primaryUser} -m 0700 ${lib.escapeShellArg configDir}
      fi
      if [ ! -e ${lib.escapeShellArg settings.configFile} ] && [ ! -L ${lib.escapeShellArg settings.configFile} ]; then
        /usr/bin/install -m 0600 -o ${lib.escapeShellArg primaryUser} /dev/null ${lib.escapeShellArg settings.configFile}
      fi
      ${lib.optionalString (seed != null) ''
        target=${lib.escapeShellArg "${configDir}/default.toml"}
        seed=${lib.escapeShellArg (toString seed)}
        if ! { [ -L "$target" ] && [ "$(readlink "$target")" = "$seed" ]; }; then
          if [ -e "$target" ] && [ ! -L "$target" ]; then
            /bin/mv -f "$target" "$target.pre-nix"
          fi
          /bin/ln -sfn "$seed" "$target"
          /usr/sbin/chown -h ${lib.escapeShellArg primaryUser} "$target"
        fi
      ''}
    '';

    # Restart after launchd has installed the current plist and the defaults
    # seed has been updated. This makes rebuilds pick up a new package binary,
    # config seed, or default.toml change without manual `server restart`.
    system.activationScripts.postActivation.text = lib.mkAfter ''
      uid=$(/usr/bin/id -u ${lib.escapeShellArg primaryUser})
      plist=${lib.escapeShellArg "${home}/Library/LaunchAgents/com.barman.agent.plist"}
      ${
        if settings.updatePlugins then
          ''
            host_loaded=0
            host_restarted=0
            if [ -f "$plist" ] && /bin/launchctl asuser "$uid" /usr/bin/sudo --user=${lib.escapeShellArg primaryUser} -- /bin/launchctl print "gui/$uid/com.barman.agent" >/dev/null 2>&1; then
              host_loaded=1
              if /bin/launchctl asuser "$uid" /usr/bin/sudo --user=${lib.escapeShellArg primaryUser} -- /bin/launchctl kickstart -k "gui/$uid/com.barman.agent" >/dev/null 2>&1; then
                host_restarted=1
              else
                echo "barman: warning: could not restart com.barman.agent after rebuild" >&2
              fi
            fi
          ''
        else
          ''
            if [ -f "$plist" ] && /bin/launchctl asuser "$uid" /usr/bin/sudo --user=${lib.escapeShellArg primaryUser} -- /bin/launchctl print "gui/$uid/com.barman.agent" >/dev/null 2>&1; then
              /bin/launchctl asuser "$uid" /usr/bin/sudo --user=${lib.escapeShellArg primaryUser} -- /bin/launchctl kickstart -k "gui/$uid/com.barman.agent" >/dev/null 2>&1 || \
                echo "barman: warning: could not restart com.barman.agent after rebuild" >&2
            fi
          ''
      }
      ${lib.optionalString settings.updatePlugins ''
        barman() {
          /bin/launchctl asuser "$uid" /usr/bin/sudo --user=${lib.escapeShellArg primaryUser} -- \
            /usr/bin/env HOME=${lib.escapeShellArg home} PATH=${lib.escapeShellArg barmanPath} ${lib.escapeShellArg (lib.getExe cfg.package)} "$@"
        }
        run_plugin_update=0
        if [ "$host_loaded" = 1 ]; then
          if [ "$host_restarted" = 1 ]; then
            ready=0
            i=0
            while [ "$i" -lt 20 ]; do
              if barman server status 2>/dev/null | /usr/bin/grep -q '"host_running": true'; then
                ready=1
                break
              fi
              i=$((i + 1))
              /bin/sleep 1
            done
            if [ "$ready" = 1 ]; then
              run_plugin_update=1
            else
              echo "barman: warning: host did not become ready; skipping plugin update on rebuild" >&2
            fi
          else
            echo "barman: warning: host was not restarted; skipping plugin update on rebuild" >&2
          fi
        else
          run_plugin_update=1
        fi
        if [ "$run_plugin_update" = 1 ]; then
          if ! barman plugin update --config ${lib.escapeShellArg settings.configFile}; then
            echo "barman: warning: plugin update on rebuild failed; keeping existing pins" >&2
          fi
        fi
      ''}
    '';
  };
}
