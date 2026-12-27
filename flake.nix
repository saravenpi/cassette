{
  description = "Cassette, a desktop DAW with a Rust audio engine and SvelteKit + Tauri frontend";

  inputs.studio.url = "git+https://forge.facile.studio/FacileStudio/studio.nix?ref=refs/tags/v0.12.1";

  outputs =
    { studio, ... }:
    let
      inherit (studio.lib) lib forAll filetFor;
      devPackages =
        pkgs:
        (with pkgs; [
          cargo
          rustc
          clippy
          rustfmt
          rust-analyzer
          bun
          nodejs
          (filetFor pkgs)
        ])
        ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux (
          with pkgs;
          [
            pkg-config
            openssl
            webkitgtk_4_1
            gtk3
            libsoup_3
            librsvg
            alsa-lib
            dbus
          ]
        );
      mkApp =
        pkgs: name: text:
        studio.lib.mkApp name (
          lib.getExe (
            pkgs.writeShellApplication {
              inherit name text;
              runtimeInputs = devPackages pkgs;
            }
          )
        );
      project = studio.lib.mkProject {
        name = "cassette";
        root = ./.;
        imageClients = {
          app = "website";
        };
        imageConfig.app = {
          name = "cassette";
          port = 3000;
          command = "node index.js";
        };
        filetConfig = {
          preset = "facile";
          ignore = null;
          kind = "app";
          gate.disable = [ "lighthouse" ];
        };
      };
    in
    project
    // {
      apps = forAll (
        pkgs:
        let
          baseApps = project.apps.${pkgs.stdenv.hostPlatform.system};
          dev = mkApp pkgs "cassette-dev" ''
            cd app && bun install --frozen-lockfile && WEBKIT_DISABLE_DMABUF_RENDERER=1 bun run tauri dev
          '';
        in
        baseApps
        // {
          install = mkApp pkgs "cassette-install" ''
            cd app && bun install --frozen-lockfile
          '';
          inherit dev;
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
        }
      );

      devShells = forAll (
        pkgs:
        let
          base = project.devShells.${pkgs.stdenv.hostPlatform.system}.default;
        in
        {
          default = base.overrideAttrs (old: {
            nativeBuildInputs = (old.nativeBuildInputs or [ ]) ++ devPackages pkgs;
          });
        }
      );
    };
}
