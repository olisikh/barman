{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.barman;
  primaryUser = config.system.primaryUser;
  home = config.users.users.${primaryUser}.home;
  logDir = builtins.dirOf cfg.logFile;
  configDir = builtins.dirOf cfg.configFile;
  tomlFormat = pkgs.formats.toml { };
  seed =
    if cfg.defaults == { } then
      null
    else
      tomlFormat.generate "barman-default.toml" cfg.defaults;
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
          (lib.getExe cfg.package)
          "server"
          "run"
          "--config"
          cfg.configFile
        ];
        RunAtLoad = true;
        KeepAlive = true;
        ThrottleInterval = 1;
        WorkingDirectory = home;
        StandardOutPath = cfg.logFile;
        StandardErrorPath = cfg.logFile;
      };
    };

    system.activationScripts.preActivation.text = lib.mkAfter ''
      if [ ! -d ${lib.escapeShellArg logDir} ]; then
        /usr/bin/install -d -o ${lib.escapeShellArg primaryUser} -m 0755 ${lib.escapeShellArg logDir}
      fi
      if [ ! -d ${lib.escapeShellArg configDir} ]; then
        /usr/bin/install -d -o ${lib.escapeShellArg primaryUser} -m 0700 ${lib.escapeShellArg configDir}
      fi
      if [ ! -e ${lib.escapeShellArg cfg.configFile} ] && [ ! -L ${lib.escapeShellArg cfg.configFile} ]; then
        /usr/bin/install -m 0600 -o ${lib.escapeShellArg primaryUser} /dev/null ${lib.escapeShellArg cfg.configFile}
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
      if [ -f "$plist" ] && /bin/launchctl asuser "$uid" /usr/bin/sudo --user=${lib.escapeShellArg primaryUser} -- /bin/launchctl print "gui/$uid/com.barman.agent" >/dev/null 2>&1; then
        /bin/launchctl asuser "$uid" /usr/bin/sudo --user=${lib.escapeShellArg primaryUser} -- /bin/launchctl kickstart -k "gui/$uid/com.barman.agent" >/dev/null 2>&1 || \
          echo "barman: warning: could not restart com.barman.agent after rebuild" >&2
      fi
    '';
  };
}
