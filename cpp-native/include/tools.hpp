#pragma once

#include <string>
#include <vector>

namespace kat {

struct HidDevice;

// argv[0] is the selected subcommand; argc/argv include that element.
int run_tool(const std::string& command, int argc, char** argv);

// Verify that an already-open hidraw descriptor still identifies the exact
// sysfs-scanned KATVR device (character-node identity, VID/PID, name, serial).
void verify_hid_device(int fd, const HidDevice& expected);

// Reject detected incomplete owner scans. Include both hidraw and matching
// /dev/bus/usb nodes in paths to catch either kind of owner.
// This is a snapshot of visible process-leader descriptor tables; it cannot
// exclude concurrent opens or descriptors held only by a non-leader thread.
void require_no_other_hid_owners(const std::vector<std::string>& paths);

// Reject hidden procfs mounts, mismatched PID namespaces and ambiguous NSpid data.
// NSpid is relative to the procfs mount. A child namespace with its own procfs
// may pass these checks; run on the host for host-wide visibility.
void require_full_proc_visibility();
// Check for the old Python daemon's command-line markers before taking ownership.
bool retired_daemon_running();

// Resolve the usbfs character node belonging to a scanned hidraw device.
std::string usbfs_node_for_hid_device(const HidDevice& device);

// Shared with the daemon: call only after its hidraw handles are closed and
// while it owns the native application lock. Requires at least one discovered
// KATVR USB device and successful open + interface-0 claim for every device;
// issues SET_IDLE where possible, holds the interfaces detached, then closes
// descriptors. Success confirms the host-side sequence, not firmware sleep.
int sleep_devices(double hold_seconds = 12.0);

} // namespace kat
