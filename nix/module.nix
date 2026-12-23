{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.programs.metis;
in
{
  options.programs.metis = {
    enable = lib.mkEnableOption "Metis Wayland desktop environment";

    package = lib.mkOption {
      type = lib.types.package;
      description = ''
        metis-desktop package. The Metis flake's `nixosModules.default` sets
        this to its own build; set it yourself when importing module.nix
        directly.
      '';
    };

    hardwareVideoEncode = lib.mkOption {
      type = lib.types.bool;
      default = pkgs.stdenv.hostPlatform.isx86_64;
      defaultText = lib.literalExpression "pkgs.stdenv.hostPlatform.isx86_64";
      description = ''
        Add the Intel VAAPI driver (`intel-media-driver`) so Metis Remote can
        encode on Intel GPUs. AMD's VAAPI driver ships with Mesa; NVIDIA NVENC
        needs `hardware.nvidia` configured separately.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [
      cfg.package
      pkgs.kitty
      pkgs.xdg-desktop-portal
      pkgs.xdg-desktop-portal-gtk
      pkgs.nftables
      # GPU names in Settings → Metis Remote → Encode GPU.
      pkgs.hwdata
    ];

    # Greeter session entry (needs passthru.providedSessions in the package).
    services.displayManager.sessionPackages = [ cfg.package ];

    xdg.portal = {
      enable = true;
      extraPortals = [
        pkgs.xdg-desktop-portal-gtk
        cfg.package
      ];
      configPackages = [ cfg.package ];
    };

    security.polkit.enable = true;
    # Lock screen + Metis Remote login. NixOS builds the standard unix auth
    # stack; fprintd / U2F follow security.pam.services.metis.{fprintAuth,u2fAuth}.
    security.pam.services.metis = { };

    hardware.graphics.enable = lib.mkDefault true;
    hardware.graphics.extraPackages = lib.mkIf cfg.hardwareVideoEncode [ pkgs.intel-media-driver ];

    services.pipewire = {
      enable = lib.mkDefault true;
      alsa.enable = lib.mkDefault true;
      pulse.enable = lib.mkDefault true;
    };
    # NetworkManager (Settings → Network) is left to the host config: forcing it
    # here would clash with networking.wireless.
    services.upower.enable = lib.mkDefault true;
    hardware.bluetooth.enable = lib.mkDefault true;
    programs.dconf.enable = lib.mkDefault true;
    fonts.enableDefaultPackages = lib.mkDefault true;
  };
}
