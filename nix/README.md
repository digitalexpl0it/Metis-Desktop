# Metis on NixOS

Metis ships a **flake** with the `metis-desktop` package, an overlay, and a
**NixOS module**. Installing is one import and one option. The target is
**nixos-unstable** (NixOS 26.05+); see
[`docs/decisions/platform-floor.md`](../docs/decisions/platform-floor.md).

## Install (NixOS module, greeter session)

In your system flake:

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    metis.url = "github:digitalexpl0it/Metis";
    metis.inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = { nixpkgs, metis, ... }: {
    nixosConfigurations.myhost = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        ./configuration.nix
        metis.nixosModules.default
        { programs.metis.enable = true; }
      ];
    };
  };
}
```

Then run `sudo nixos-rebuild switch --flake .#myhost`, log out, and pick
**Metis** at the greeter (GDM, SDDM, greetd, …).

`nixosModules.default` sets `programs.metis.package` to the flake's own build.
The module enables:

- the greeter session entry (`services.displayManager.sessionPackages`)
- `metis-greeter` in the package (`$out/bin/metis-greeter`); greetd itself is
  still host config, and enabling Metis does not switch the display manager.
  The package also ships `$out/lib/metis/libmetis-greeter-input.so`. Point
  greetd at cage with `LD_PRELOAD` of that library (or the system-profile
  path) so touchpad taps click; cage leaves tap-to-click off. The NixOS
  module also installs `/etc/profile.d/metis-greeter-input.sh`, which loads
  the helper on every greetd login-screen start.
- the Metis xdg-desktop-portal backend plus `xdg-desktop-portal-gtk`
- PolicyKit
- a `metis` PAM service, used by the lock screen and Metis Remote login
- PipeWire with ALSA and Pulse
- UPower, Bluetooth, dconf and the default fonts
- `hwdata`, for GPU names in the Metis Remote encode picker

Everything except the package, session, portal and PAM is `mkDefault`, so your
own config wins.

NetworkManager is **not** forced, because it would clash with
`networking.wireless`. Enable `networking.networkmanager.enable = true` if you
want Settings → Network.

### Options

| Option | Default | Effect |
| --- | --- | --- |
| `programs.metis.enable` | `false` | Install Metis and wire the session |
| `programs.metis.package` | flake build | Override the package (e.g. a local checkout) |
| `programs.metis.hardwareVideoEncode` | `true` on x86_64 | Add `intel-media-driver` for Intel VAAPI encode in Metis Remote |

AMD VAAPI comes with Mesa. NVIDIA NVENC needs `hardware.nvidia` configured as
usual; the nixpkgs FFmpeg is built with NVENC, VAAPI and Vulkan.

### Without the flake module

Import [`module.nix`](module.nix) directly and set the package yourself:

```nix
{ pkgs, ... }:
let metis = builtins.getFlake "github:digitalexpl0it/Metis";
in {
  imports = [ "${metis}/nix/module.nix" ];
  programs.metis.enable = true;
  programs.metis.package = metis.packages.${pkgs.stdenv.hostPlatform.system}.metis-desktop;
}
```

## Quick try (no system rebuild)

```bash
nix build github:digitalexpl0it/Metis#metis-desktop
nix develop github:digitalexpl0it/Metis   # rustc / cargo / clippy / cargo-deny shell
```

Prefer a nested session first. It is safe and does not take over your login:

```bash
git clone https://github.com/digitalexpl0it/Metis && cd Metis
nix develop
cd metis-os-workspace/metis-shell && ./run-metis.sh --session
```

See the [User Guide](../docs/USER_GUIDE.md#1-launching-metis) for nested vs DRM.

## Packaging notes

- Package: [`metis-desktop.nix`](metis-desktop.nix). It reads the version and
  MSRV from the workspace `Cargo.toml`, and asserts GTK ≥ 4.22,
  gtk4-layer-shell ≥ 1.3 and FFmpeg ≥ 8.0.
- Git dependencies (smithay) are fetched with
  `cargoLock.allowBuiltinFetchGit`. Bumping the smithay rev needs no hash edits.
- The FHS layout comes from the same `scripts/stage-fhs.sh` used by the `.deb`
  and the Arch package. The install is relocated into `$out`, and the session,
  portal, D-Bus and polkit paths are rewritten to store paths.
- GTK apps are wrapped with `wrapGAppsHook4`. The compositor, polkit agent and
  `metis-remote` stay unwrapped on purpose: they are matched by `/proc` exe
  name, and `metis-remote` is the pkexec target.
- Module: [`module.nix`](module.nix). Flake: [`../flake.nix`](../flake.nix).
  `nix flake check` builds the package and evaluates a minimal NixOS system
  with the module.
- CI: [`.github/workflows/nix-flake.yml`](../.github/workflows/nix-flake.yml)
  (blocking).

Broader packaging matrix (Ubuntu `.deb`, Arch PKGBUILD / AUR):
[`docs/PACKAGING.md`](../docs/PACKAGING.md).
