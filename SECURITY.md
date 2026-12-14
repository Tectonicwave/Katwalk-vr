# Security policy

This is an unofficial Linux controller and VR integration for KAT Walk
hardware. Please report security defects, privacy leaks and unsafe movement
behaviour privately before publishing exploit details.

## Reporting

Use the repository's private vulnerability reporting feature if it is enabled.
Otherwise, ask a maintainer for a private reporting channel without including
the vulnerability details in a public issue. There is no published response
time or guaranteed support period.

Include the project version and commit, Linux distribution, VR runtime, affected
component, reproduction steps and impact. Use synthetic or redacted examples.
Do not include passwords, password digests, login tokens, cookies, account or
device identifiers, private activity history or unredacted captures. If movement
continues unexpectedly, stop using the affected setup and disconnect the receiver
if necessary before investigating.

## Local data and network access

- Settings, calibration and activity data are stored under
  `$XDG_CONFIG_HOME/katwalk` (normally `~/.config/katwalk`; the settings
  path falls back to `/tmp/katwalk` if neither environment variable is set).
  Local activity includes profile and walking history, interval records and journal state.
  Desktop avatar selection and notification read state are also local.
- VR input and HUD components exchange local runtime files and shared state.
  Development captures and crash dumps can contain sensitive information;
  review them before sharing. Local storage is not an encrypted vault.
- The public application's fitness journal uses the local-only delivery adapter.
  Recording a walk does not send activity to KAT services.
- Optional KAT sign-in sends the entered email, legacy MD5 password digest and
  approved Ethernet MAC address to the vendor's HTTPS login service. The
  account integration requests fitness statistics for the signed-in account.
  Credentials are not saved as persistent account credentials by this client.
  The legacy digest is sensitive and should be treated like a password.
- Guest community requests retrieve game listings, help and notifications.
  Artwork requests use validated vendor and Steam image URLs. The release
  checker contacts GitHub for stable-release information automatically at
  startup and periodically while the application is open, and on manual request.
  Remote services can observe network requests and the connecting IP address.
  Updates are not installed automatically.

## Local access and release checks

Run the controller as a normal desktop user. The installation scripts and udev
rules grant the access needed for receiver and optional gamepad operation; review
those files before installing them. Do not run the desktop application as root.

The public boundary guard checks release candidates for known private activity
transport and credential patterns, and has synthetic positive and negative
fixtures. Run both checks before submitting changes:

```sh
./scripts/check-public-boundary.sh --self-test
./scripts/check-public-boundary.sh
```

The check detects known patterns. It cannot prove that the tree contains no sensitive data.
Review source, history, assets and distribution contents separately. Automated
tests do not establish physical hardware safety or third-party service security.
