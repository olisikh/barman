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
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];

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
    '';
  };
}
