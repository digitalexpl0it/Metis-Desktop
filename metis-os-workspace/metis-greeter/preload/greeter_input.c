/*
 * Touchpad defaults for the cage-hosted Metis login screen.
 *
 * cage 0.2.1 never calls libinput tap / disable-while-typing helpers, and
 * libinput leaves tap-to-click off. Laptop users then see the pointer move
 * and no click. The helper is loaded into cage with LD_PRELOAD so the first
 * libinput device event turns those options on.
 *
 * Symbols are resolved with dlsym so the library loads even when the process
 * has not opened libinput yet (the greeter inherits the environment).
 */

#define _GNU_SOURCE

#include <dlfcn.h>
#include <libinput.h>
#include <stddef.h>
#include <syslog.h>

#define LOGGED_MAX 16

static struct libinput_device *logged_devices[LOGGED_MAX];
static int logged_count;

static void *next_symbol(const char *name)
{
	return dlsym(RTLD_NEXT, name);
}

static void log_once(const char *message, struct libinput_device *device)
{
	const char *(*get_name)(struct libinput_device *);
	const char *name = "touchpad";
	int i;

	for (i = 0; i < logged_count; i++) {
		if (logged_devices[i] == device)
			return;
	}
	if (logged_count < LOGGED_MAX)
		logged_devices[logged_count++] = device;

	get_name = (const char *(*)(struct libinput_device *))next_symbol(
		"libinput_device_get_name");
	if (device != NULL && get_name != NULL) {
		const char *found = get_name(device);
		if (found != NULL && found[0] != '\0')
			name = found;
	}
	syslog(LOG_INFO, "%s on %s", message, name);
}

static void enable_login_touchpad(struct libinput_device *device)
{
	int (*tap_fingers)(struct libinput_device *);
	enum libinput_config_tap_state (*tap_get)(struct libinput_device *);
	enum libinput_config_status (*tap_set)(struct libinput_device *,
					      enum libinput_config_tap_state);
	enum libinput_config_status (*drag_set)(struct libinput_device *,
					       enum libinput_config_drag_state);
	int (*dwt_available)(struct libinput_device *);
	enum libinput_config_status (*dwt_set)(struct libinput_device *,
					      enum libinput_config_dwt_state);

	if (device == NULL)
		return;

	tap_fingers = (int (*)(struct libinput_device *))next_symbol(
		"libinput_device_config_tap_get_finger_count");
	if (tap_fingers == NULL || tap_fingers(device) <= 0)
		return;

	tap_get = (enum libinput_config_tap_state (*)(struct libinput_device *))
		next_symbol("libinput_device_config_tap_get_enabled");
	tap_set = (enum libinput_config_status (*)(struct libinput_device *,
						  enum libinput_config_tap_state))
		next_symbol("libinput_device_config_tap_set_enabled");
	if (tap_set != NULL) {
		enum libinput_config_status status =
			tap_set(device, LIBINPUT_CONFIG_TAP_ENABLED);
		if (status == LIBINPUT_CONFIG_STATUS_SUCCESS)
			log_once("tap-to-click enabled", device);
		else
			syslog(LOG_WARNING, "tap-to-click failed status=%d",
			       (int)status);
	} else {
		syslog(LOG_ERR, "libinput tap helper missing");
	}

	drag_set = (enum libinput_config_status (*)(struct libinput_device *,
						   enum libinput_config_drag_state))
		next_symbol("libinput_device_config_tap_set_drag_enabled");
	if (drag_set != NULL)
		drag_set(device, LIBINPUT_CONFIG_DRAG_ENABLED);

	dwt_available = (int (*)(struct libinput_device *))next_symbol(
		"libinput_device_config_dwt_is_available");
	dwt_set = (enum libinput_config_status (*)(struct libinput_device *,
						  enum libinput_config_dwt_state))
		next_symbol("libinput_device_config_dwt_set_enabled");
	if (dwt_available != NULL && dwt_set != NULL && dwt_available(device))
		dwt_set(device, LIBINPUT_CONFIG_DWT_ENABLED);

	if (tap_get != NULL && tap_get(device) != LIBINPUT_CONFIG_TAP_ENABLED)
		syslog(LOG_WARNING, "tap-to-click still off after enable");
}

static void enable_from_event(struct libinput_event *event)
{
	static enum libinput_event_type (*event_type)(struct libinput_event *);
	static struct libinput_device *(*event_device)(struct libinput_event *);

	if (event == NULL)
		return;
	if (event_type == NULL)
		event_type = (enum libinput_event_type (*)(struct libinput_event *))
			next_symbol("libinput_event_get_type");
	if (event_device == NULL)
		event_device = (struct libinput_device *(*)(struct libinput_event *))
			next_symbol("libinput_event_get_device");
	if (event_type == NULL || event_device == NULL) {
		syslog(LOG_ERR, "libinput event helpers missing");
		return;
	}
	if (event_type(event) == LIBINPUT_EVENT_DEVICE_ADDED)
		enable_login_touchpad(event_device(event));
}

__attribute__((constructor)) static void helper_loaded(void)
{
	openlog("metis-greeter-input", LOG_PID, LOG_AUTHPRIV);
	syslog(LOG_INFO, "login touchpad helper loaded");
}

struct libinput_event *libinput_get_event(struct libinput *libinput)
{
	static struct libinput_event *(*real_get_event)(struct libinput *);
	struct libinput_event *event;

	if (real_get_event == NULL)
		real_get_event = (struct libinput_event *(*)(struct libinput *))
			next_symbol("libinput_get_event");
	if (real_get_event == NULL) {
		syslog(LOG_ERR, "libinput_get_event missing");
		return NULL;
	}

	event = real_get_event(libinput);
	enable_from_event(event);
	return event;
}

struct libinput_device *libinput_event_get_device(struct libinput_event *event)
{
	static struct libinput_device *(*real_get_device)(struct libinput_event *);
	struct libinput_device *device;

	if (real_get_device == NULL)
		real_get_device =
			(struct libinput_device *(*)(struct libinput_event *))
				next_symbol("libinput_event_get_device");
	if (real_get_device == NULL)
		return NULL;

	device = real_get_device(event);
	/* wlroots reads the device on DEVICE_ADDED even if get_event is not interposed. */
	enable_from_event(event);
	return device;
}

enum libinput_config_status
libinput_device_config_tap_set_enabled(struct libinput_device *device,
				       enum libinput_config_tap_state state)
{
	static enum libinput_config_status (*real_set)(
		struct libinput_device *, enum libinput_config_tap_state);
	static int (*tap_fingers)(struct libinput_device *);

	if (real_set == NULL)
		real_set = (enum libinput_config_status (*)(
			struct libinput_device *, enum libinput_config_tap_state))
			next_symbol("libinput_device_config_tap_set_enabled");
	if (real_set == NULL)
		return LIBINPUT_CONFIG_STATUS_UNSUPPORTED;

	if (tap_fingers == NULL)
		tap_fingers = (int (*)(struct libinput_device *))next_symbol(
			"libinput_device_config_tap_get_finger_count");
	if (device != NULL && tap_fingers != NULL && tap_fingers(device) > 0)
		state = LIBINPUT_CONFIG_TAP_ENABLED;

	return real_set(device, state);
}
