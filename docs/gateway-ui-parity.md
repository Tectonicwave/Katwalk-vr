# Gateway UI parity checklist

Reference: nine user-supplied Gateway screenshots, 2026-12-12. The goal is
equivalent functionality and page organization in the existing Linux theme,
not reproduction of the official artwork, branding, private account values,
or visual assets. Screenshot observations do not establish a server or
hardware protocol. Source builds support local profiles, optional read-only sign-in and public community feeds.

## Profile and community

| Target | Acceptance requirement |
| --- | --- |
| Unified identity | One local profile, optional account sign-in, local history survives offline use and disconnect. Display actual server avatar/title only when supported; no duplicate identity or merged totals. |
| Achievement Center | Device Pioneer (10), Mileage Legends (10), Time Alchemist (8), KAT Vanguard (5). Display actual category totals, earned/locked icons and title only from authorized validated records. A reference catalogue is not proof of earned badges. |
| Walker Ranking | Actual server-ordered rank, name, title, device and step count; separate own-user row; explicit unranked/unavailable rather than zero. No estimated activity uploads or reward manipulation. |
| Fitness | Local dated history and clearly separate server day/month/lifetime data. Add weekly/monthly charts only from supported dated records; distinguish measured events from estimates. |
| Avatar selector | Real catalogue, selected/unlocked/locked state and cost from verified response; explicit selection confirmation. Do not bundle official assets or infer unlocks. |
| Edit profile | Name, country, gender, birthday, shoe size, height, weight, waistline; metric/imperial presentation. Local walking inputs stay local; supported account edits require explicit confirmation. |
| Account management | Officially supported authentication, optional secure sign-in persistence, logout/revocation, password change and deletion; destructive actions require separate explicit confirmation. |
| Notifications | Distinguish public announcements from account inbox; do not silently treat them as the same. Archive/delete only within verified scope. |
| Games / Help | Existing guest feeds, responsive game art grid, automatic first-open loading and explicit retry. |

## VR overlays

Official UI has VR HUD and VR ArmView views, a master enable, preview with
drag positioning, module enable/size/reset, and six visible modules: heart
rate, today's rank, device direction, fitness data, device status, current
time. Current production wrist overlay is a fixed panel with Debug, Sensors
and Setup views. It supports placement, width, wrist choice, visibility
thresholds and grip-drag through `hud.conf`; it does not have independent
module composition or a live master toggle. Desktop placement configuration
must preserve unrecognized keys and existing drag placement, refuse stale
drafts, and clearly distinguish a schematic preview from actual VR rendering.

Remaining runtime acceptance: module rendering and persistence, separate
head/wrist placements, measured direction/device readings, actual local time,
clearly labelled fitness estimates, authenticated rank if available, real
heart-rate source if available, and offline/live VR checks with neutral input
and unchanged locomotion. Missing signals must be unavailable, not zero.

## Sensor Manager

Official UI shows direction sensor, left shoe, right shoe and integrated
receiver, kit/connection/pairing state and serial fields. It offers initial
pairing, quick re-pairing, firmware update and troubleshooting. Linux should
show actual available readiness, report rates, battery, receiver diagnostics,
direction firmware and existing recenter/calibration paths. Never infer a
serial, hardware identity, pairing status or firmware revision from absence
of data. Pairing and firmware update need verified hardware-specific protocol,
explicit operator consent, recovery procedure and live validation; the
screenshots alone are not a basis for device writes.

## Release gate

For every feature distinguish reference-only, implemented/offline-tested and
live-verified. Run formatting, lint, full tests and release build; test narrow
and wide layout, offline/connected/error states and real interaction. Do not
claim full Gateway parity while account-service or hardware functions remain
unavailable. Preserve local history and existing VR movement behavior. No
publication without user direction and licence/provenance review.
