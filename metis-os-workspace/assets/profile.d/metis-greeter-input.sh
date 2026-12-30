# Load the Metis login-screen touchpad helper into cage.
#
# greetd reads /etc/greetd/config.toml when the daemon starts and keeps that
# greeter command until greetd itself restarts. It still sources /etc/profile
# on every greeter start, and GREETD_SOCK is set only for that greeter
# session, so this snippet turns tap-to-click on even when the cached
# command does not yet include LD_PRELOAD.

if [ -n "${GREETD_SOCK-}" ]; then
	for _metis_tap in \
		/usr/local/lib/metis/libmetis-greeter-input.so \
		/usr/lib/metis/libmetis-greeter-input.so \
		/usr/lib/x86_64-linux-gnu/metis/libmetis-greeter-input.so \
		/run/current-system/sw/lib/metis/libmetis-greeter-input.so
	do
		[ -f "$_metis_tap" ] || continue
		[ -L "$_metis_tap" ] && continue
		_metis_uid=$(stat -c %u "$_metis_tap" 2>/dev/null) || continue
		[ "$_metis_uid" = 0 ] || continue
		# Group- or other-writable helpers are refused.
		if [ -n "$(find "$_metis_tap" -prune -perm /022 2>/dev/null)" ]; then
			continue
		fi
		case ":${LD_PRELOAD-}:" in
		*:"$_metis_tap":*) ;;
		*)
			if [ -n "${LD_PRELOAD-}" ]; then
				LD_PRELOAD="$_metis_tap:$LD_PRELOAD"
			else
				LD_PRELOAD="$_metis_tap"
			fi
			export LD_PRELOAD
			;;
		esac
		break
	done
	unset _metis_tap _metis_uid
fi
