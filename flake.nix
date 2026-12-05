{
  description = "skills-mcp";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, rust-overlay, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };
        rustToolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
      in
      {
        devShells.default = pkgs.mkShell {
          packages = [
            rustToolchain
            pkgs.rust-analyzer
            pkgs.just
            pkgs.uv
            pkgs.prek
            # Web UI (ui/)
            pkgs.nodejs_26
            pkgs.pnpm
            # Deployment tools
            pkgs.docker-compose
            pkgs.kubernetes-helm
          ];

          shellHook = ''
            export CARGO_INSTALL_ROOT="$PWD/.cargo-install"
            export PATH="$CARGO_INSTALL_ROOT/bin:$PATH"
            export PQ_LIB_DIR="${pkgs.lib.getLib pkgs.postgresql}/lib"
          '';
        };
      });
}
