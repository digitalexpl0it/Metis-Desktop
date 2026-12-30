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

    greeter.signIn = {
      mode = lib.mkOption {
        type = lib.types.enum [
          "local"
          "local-idp"
          "idp"
        ];
        default = "local";
        description = ''
          How the Metis login screen (PAM service `metis-greeter`) signs people
          in: `local` passwords only, `local-idp` (the greeter offers both), or
          `idp` (work or school account only; TTY / SSH logins keep their own
          stacks). The identity provider itself is configured in
          /etc/metis/auth.json (Settings → Sign-in & Identity, or
          `metis-authctl idp set`); `metis-authctl` prints the matching values
          for this option on NixOS. Point greetd at the service with
          `services.greetd.settings.general.service = "metis-greeter"`.
        '';
      };
      idp = lib.mkOption {
        type = lib.types.strMatching "[a-z][a-z0-9_-]{0,31}";
        default = "okta";
        description = "Entry under `idps` in /etc/metis/auth.json used by `pam_metis`.";
      };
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

    # greetd sources /etc/profile on each greeter start. Load the tap helper
    # even when the cached greetd command does not yet include LD_PRELOAD.
    environment.etc."profile.d/metis-greeter-input.sh".source =
      "${cfg.package}/share/metis/metis-greeter-input.sh";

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

    # Login screen. `local-idp` is a jump rule, never `sufficient`: choosing
    # the local password makes pam_metis return PAM_IGNORE and pam_unix runs;
    # a failed IdP sign-in ends the attempt.
    security.pam.services.metis-greeter = lib.mkMerge [
      {
        # Metis sessions use metis-secretsd, not gnome-keyring.
        enableGnomeKeyring = false;
      }
      (lib.mkIf (cfg.greeter.signIn.mode != "local") {
        rules.auth.metis = {
          order = config.security.pam.services.metis-greeter.rules.auth.unix.order - 10;
          control =
            if cfg.greeter.signIn.mode == "idp" then
              "required"
            else
              "[success=done ignore=ignore authinfo_unavail=ignore default=die]";
          modulePath = "${cfg.package}/lib/security/pam_metis.so";
          args = [
            "ui=metis"
            "idp=${cfg.greeter.signIn.idp}"
          ];
        };
      })
      (lib.mkIf (cfg.greeter.signIn.mode == "idp") { unixAuth = false; })
      {
        # Drop a login ticket so metis-secretsd unlocks after password or Okta.
        rules.session.metisKeyring = {
          order = 12900;
          control = "optional";
          modulePath = "${cfg.package}/lib/security/pam_metis.so";
          args = [ "ui=metis" ];
        };
      }
    ];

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
