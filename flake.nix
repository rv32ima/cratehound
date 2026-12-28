{
  description = "cratehound - rate-limit-safe Lidarr <-> slskd + tiddl bridge in Rust";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
      crane,
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
        craneLib = crane.mkLib pkgs;

        ui = pkgs.buildNpmPackage {
          pname = "cratehound-ui";
          version = "0.1.0";
          src = ./ui;
          npmDeps = pkgs.importNpmLock {
            npmRoot = ./ui;
          };
          npmConfigHook = pkgs.importNpmLock.npmConfigHook;
          installPhase = ''
            runHook preInstall
            mkdir -p $out
            cp dist/index.html $out/index.html
            runHook postInstall
          '';
        };

        src = craneLib.cleanCargoSource ./.;

        commonArgs = {
          inherit src;
          strictDeps = true;
          preBuild = ''
            mkdir -p ui/dist
            cp ${ui}/index.html ui/dist/index.html
          '';
        };

        cargoArtifacts = craneLib.buildDepsOnly (
          commonArgs
          // {
            preBuild = "";
          }
        );

        cratehound = craneLib.buildPackage (
          commonArgs
          // {
            inherit cargoArtifacts;
            meta = {
              description = "Rate-limit-safe Lidarr <-> slskd + tiddl bridge with local indexing and web UI";
              mainProgram = "cratehound";
            };
          }
        );
      in
      {
        checks = {
          inherit cratehound;
          cratehound-clippy = craneLib.cargoClippy (
            commonArgs
            // {
              inherit cargoArtifacts;
              cargoClippyExtraArgs = "--all-targets -- --deny warnings";
            }
          );
        };

        packages = {
          default = cratehound;
          inherit cratehound ui;
        };

        devShells.default = craneLib.devShell {
          checks = self.checks.${system};
          packages = [
            pkgs.rust-analyzer
            pkgs.sqlite
            pkgs.nodejs_22
          ];
          RUST_LOG = "cratehound=debug,tower_http=info";
        };
      }
    )
    // {
      nixosModules = {
        default = self.nixosModules.cratehound;
        cratehound = import ./nix/module.nix self;
      };
    };
}
