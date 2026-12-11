# Hardware and device support

The desktop controller accepts HID reports from a KAT Walk receiver. Support
depends on the actual report format and device identity, not just the model name
printed on the treadmill. Do not assume that an untested model is compatible.

## Input sources

| Input | Use in the native controller |
| --- | --- |
| Direction sensor | Estimates body heading; recentering establishes the forward reference. |
| Left and right shoe sensors | Supply movement samples for the gait and direction estimators. |
| Receiver | Transports reports from the wireless sensors to the host. |
| Optional seat/position device | Supplies auxiliary status; not required for normal standing movement. |
| Optional armband | Supplies auxiliary status; not required for movement. |

The device page distinguishes sensor samples from repeated software output
updates. A missing or sleeping sensor cannot supply fresh motion information.
Battery indications are estimates, not measurements of remaining charge time.

## Device setup and diagnosis

1. Connect the receiver and apply the USB access rule described in the root README.
2. Close any other treadmill controller before opening the desktop application.
3. Wake the direction sensor and both shoes, then check their status on the Device page.
4. Follow the calibration screen and recenter while facing forward.
5. Select the VR output route appropriate for the game and runtime.

If movement reports are absent, check power, sensor pairing, USB permissions and
exclusive device ownership before changing locomotion settings. The read-only
capture command in the native tools can help distinguish absent reports from
movement calibration issues. It does not send initialization or vibration commands.

## Output and limitations

Vibration is optional and device-dependent. Do not infer that an unknown
receiver supports a command simply because it has the same USB vendor ID.
Close the controller normally to allow the receiver shutdown sequence to finish.
The application does not require automatic kernel driver detach/rebind.

The native source and regression tests describe the implemented behavior.
Historical packet observations are documented separately in
[protocol research](PLUSE-PROTOCOL.md); they are not a universal hardware
compatibility certification. New devices and unresolved report fields require
their own observations before they can be declared supported.
