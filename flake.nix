{
  description = "Metis Wayland desktop environment";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      metisFor = pkgs: pkgs.callPackage ./nix/metis-desktop.nix { src = self; };
    in
    {
      packages = forAllSystems (system:
        let
          metisDesktop = metisFor nixpkgs.legacyPackages.${system};
        in
        {
          default = metisDesktop;
          metis-desktop = metisDesktop;
        });

      overlays.default = final: _prev: { metis-desktop = metisFor final; };

      # `programs.metis.enable = true;` is all a NixOS config needs: the module
      # defaults to this flake's package for the host system.
      nixosModules.default = { lib, pkgs, ... }: {
        imports = [ ./nix/module.nix ];
        programs.metis.package = lib.mkDefault self.packages.${pkgs.stdenv.hostPlatform.system}.metis-desktop;
      };
      nixosModules.metis = self.nixosModules.default;

      checks = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          # Minimal NixOS system with the module on; evaluated, never booted.
          nixos = nixpkgs.lib.nixosSystem {
            inherit system;
            modules = [
              self.nixosModules.default
              {
                programs.metis.enable = true;
                boot.loader.grub.enable = false;
                fileSystems."/" = { device = "none"; fsType = "tmpfs"; };
                system.stateVersion = "26.05";
              }
            ];
          };
          toplevel = builtins.unsafeDiscardStringContext nixos.config.system.build.toplevel.drvPath;
        in
        {
          metis-desktop = self.packages.${system}.metis-desktop;
          module-eval = pkgs.runCommand "metis-module-eval" { } ''
            echo ${toplevel} > $out
          '';
        });

      devShells = forAllSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system}; in {
          default = pkgs.mkShell {
            inputsFrom = [ self.packages.${system}.metis-desktop ];
            packages = with pkgs; [ rustc cargo rustfmt clippy pkg-config cargo-deny ];
          };
        });

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt);
    };
}
