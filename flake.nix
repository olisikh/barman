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

        # Keep the macOS TCC identity stable across Nix rebuilds. TCC records a
        # standalone executable by its changing Nix store path (type 1), even
        # when it has a custom designated requirement. Installing a real app
        # bundle with a signed Info.plist gives TCC a stable bundle identifier
        # (type 0), while the explicit designated requirement keeps the gate
        # tied to the identifier rather than each binary's cdhash. This lets
        # macOS remember Apple Events consent for Spotify across rebuilds.
        postFixup = ''
          app="$out/Applications/Barman.app"
          mkdir -p "$app/Contents/MacOS"
          cp "$out/bin/barman" "$app/Contents/MacOS/barman"
          cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleDisplayName</key><string>Barman</string>
  <key>CFBundleExecutable</key><string>barman</string>
  <key>CFBundleIdentifier</key><string>com.olisikh.barman</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>Barman</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>CFBundleVersion</key><string>0.1.0</string>
  <key>LSUIElement</key><true/>
  <key>NSAppleEventsUsageDescription</key><string>Barman controls media apps such as Spotify for its status-bar widgets.</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
          /usr/bin/codesign --force --sign - \
            --identifier com.olisikh.barman \
            -r='designated => identifier "com.olisikh.barman"' \
            "$app"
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
