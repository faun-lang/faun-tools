{
  inputs.nixpkgs.url = "github:nixos/nixpkgs/nixos-26.11";

  outputs =
    { self, nixpkgs, ... }:
    let
      inherit (nixpkgs) lib;
      forAllSystems =
        outputs:
        lib.genAttrs [
          "x86_64-linux"
          "aarch64-linux"
          "aarch64-darwin"
        ] (system: outputs nixpkgs.legacyPackages.${system});

      # A crate of Faun's reads files beside it, such as the standard library.
      # Nix's Cargo support unpacks each crate alone, so Faun is fetched whole,
      # at the revision `Cargo.lock` has, and its crates are named by path.
      url = "https://github.com/faun-lang/faun";
      lock = builtins.readFile ./Cargo.lock;
      revision = lib.head (lib.splitString "\"" (lib.elemAt (lib.splitString "git+${url}#" lock) 1));
      faun = builtins.fetchGit {
        inherit url;
        rev = revision;
        allRefs = true;
      };

      lockByPath = lib.replaceStrings [ "source = \"git+${url}#${revision}\"\n" ] [ "" ] lock;

      # Each is a crate of the same name in `src`, without `faun-`.
      tools = [
        "faun-fmt"
        "faun-lint"
        "faun-lsp"
      ];
      tool =
        pkgs: name:
        pkgs.rustPlatform.buildRustPackage {
          pname = name;
          version = (lib.importTOML ./Cargo.toml).workspace.package.version;
          src = self;
          cargoLock.lockFileContents = lockByPath;
          postPatch = ''
            cp ${pkgs.writeText "Cargo.lock" lockByPath} Cargo.lock
            sed -Ei 's|^faun-(.*) = \{ git = "${url}" \}|faun-\1 = { path = "${faun}/src/\1" }|' Cargo.toml
            # The targets have a folder of their own.
            sed -Ei 's#/src/(aarch64|armv6m|mos6502|wasm32|x86-64)"#/src/targets/\1"#' Cargo.toml
          '';
          # zstd-sys links the system's zstd, which it finds by pkg-config.
          nativeBuildInputs = [ pkgs.pkg-config ];
          buildInputs = [ pkgs.zstd ];
          # For `--version`, since the lock file has it no more.
          FAUN_REVISION = revision;
          cargoBuildFlags = [ "--package=${name}" ];
          cargoTestFlags = [ "--package=${name}" ];
          meta.mainProgram = name;
        };
    in
    {
      packages = forAllSystems (pkgs: lib.genAttrs tools (tool pkgs));

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            clippy
            just
            nixfmt
            rust-analyzer
            rustc
            rustfmt
          ];
        };
      });
    };
}
