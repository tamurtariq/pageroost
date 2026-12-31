{
  description = "PageRoost x86-64 Linux host CLI and development shell";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/2b3e32f383b898dd2d63f0133062d3f176925674";

  outputs = { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      inherit (pkgs) lib;
      version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;
      cli = pkgs.rustPlatform.buildRustPackage {
        pname = "pageroost";
        inherit version;
        PAGEROOST_NIX_REVISION = self.rev or "unknown";
        src = lib.fileset.toSource {
          root = ./.;
          fileset = lib.fileset.unions [ ./Cargo.toml ./Cargo.lock ./crates ./LICENSE ];
        };
        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = [ "-p" "pageroost" ];
        cargoTestFlags = [ "-p" "pageroost" "-p" "pageroost-policy" "-p" "pageroost-protocol" ];
        postInstall = ''
          install -Dm644 LICENSE "$out/share/licenses/pageroost/LICENSE"
        '';
        meta = {
          description = "Host CLI for local PageRoost Firecracker microVMs";
          homepage = "https://tools.foviq.com/open-source/pageroost/";
          license = lib.licenses.mit;
          mainProgram = "pageroost";
          platforms = [ system ];
        };
      };
    in {
      packages.${system} = { default = cli; pageroost = cli; };
      checks.${system}.cli = cli;
      devShells.${system}.default = pkgs.mkShell {
        packages = with pkgs; [ cargo rustc rustfmt clippy python3 ];
      };
    };
}
