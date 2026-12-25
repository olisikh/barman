{
  description = "Barman macOS status bar";

  inputs.nixpkgs.url = "github:nixos/nixpkgs/nixpkgs-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "aarch64-darwin" "x86_64-darwin" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      barmanPackage = pkgs: pkgs.rustPlatform.buildRustPackage {
        pname = "barman";
        version = "0.1.0";

        src = self;

        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = [ "--workspace" ];
        cargoTestFlags = [ "--workspace" ];
        nativeBuildInputs = [ pkgs.git ];
        preCheck = ''
          export HOME="$TMPDIR"
        '';

        # Keep the macOS TCC identity stable across Nix rebuilds. Without an
        # explicit designated requirement, ad-hoc linker signatures fall back
        # to a cdhash requirement, so every rebuilt binary prompts again for
        # Apple Events access (for example Spotify automation).
        postFixup = ''
          /usr/bin/codesign --force --sign - \
            --identifier com.olisikh.barman \
            -r='designated => identifier "com.olisikh.barman"' \
            "$out/bin/barman"
        '';

        meta = {
          description = "A native Rust macOS status bar with Lua plugins";
          homepage = "https://github.com/olisikh/barman";
          license = nixpkgs.lib.licenses.mit;
          mainProgram = "barman";
          platforms = nixpkgs.lib.platforms.darwin;
        };
      };
    in
    {
      packages = forAllSystems (system: let
        pkgs = nixpkgs.legacyPackages.${system};
        barman = barmanPackage pkgs;
      in {
        default = barman;
        inherit barman;
      });

      overlays.default = final: prev: {
        barman = barmanPackage final;
      };

      darwinModules.default = import ./nix/darwin-module.nix { inherit self; };
      darwinModules.barman = self.darwinModules.default;
    };
}
