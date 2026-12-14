{
  description = "Cassette, a desktop DAW with a Rust audio engine and SvelteKit + Tauri frontend";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.filet.url = "git+https://forge.facile.studio/FacileStudio/filet?ref=refs/tags/v1.5.0";
  inputs.filet.inputs.nixpkgs.follows = "nixpkgs";

  outputs = { nixpkgs, filet, ... }:
    let
      inherit (nixpkgs) lib;
      systems = [ "aarch64-darwin" "aarch64-linux" "x86_64-linux" ];
      forAll = f: lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      devPackages = pkgs:
        (with pkgs; [
          cargo
          rustc
          clippy
          rustfmt
          rust-analyzer
          bun
          nodejs
          filet.packages.${pkgs.stdenv.hostPlatform.system}.default
        ]) ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux (with pkgs; [
          pkg-config
          openssl
          webkitgtk_4_1
          gtk3
          libsoup_3
          librsvg
          alsa-lib
          dbus
        ]);
      mkApp = pkgs: name: text: {
        type = "app";
        program = lib.getExe (pkgs.writeShellApplication {
          inherit name text;
          runtimeInputs = devPackages pkgs;
        });
      };
    in
    {
      apps = forAll (pkgs: rec {
        install = mkApp pkgs "cassette-install" ''
          cd app && bun install --frozen-lockfile
        '';
        dev = mkApp pkgs "cassette-dev" ''
          cd app && bun install --frozen-lockfile && WEBKIT_DISABLE_DMABUF_RENDERER=1 bun run tauri dev
        '';
        default = dev;
        build = mkApp pkgs "cassette-build" ''
          cd app && bun install --frozen-lockfile && bun run tauri build
        '';
        test = mkApp pkgs "cassette-test" ''
          (cd app && bun install --frozen-lockfile)
          cargo test
          (cd app && bun test)
          bun test ./.github/scripts
        '';
        check = mkApp pkgs "cassette-check" ''
          (cd app && bun install --frozen-lockfile)
          cargo fmt --check
          cargo clippy --all-targets -- -D warnings
          (cd app/src-tauri && cargo fmt --check && cargo clippy --locked -- -D warnings)
          (cd app && bun run check)
        '';
        format = mkApp pkgs "cassette-format" ''
          cargo fmt
          (cd app/src-tauri && cargo fmt)
        '';
        hooks = mkApp pkgs "cassette-hooks" ''
          filet hooks install
        '';
        filet = mkApp pkgs "cassette-filet" ''
          filet check .
        '';
      });

      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = devPackages pkgs;
          shellHook = ''
            if [ -d .git ]; then filet hooks install >/dev/null 2>&1 || true; fi
          '';
        };
      });
    };
}
