# Changelog of this fork

What each release of [this fork](https://github.com/FrancescoDT-me/hypertask) changes for who uses it, newest first, in the
format of [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). "0.3.2-fork.8" is the fork's eighth revision, on
HyperTask 0.3.2; what the original changes is in [its own releases](https://github.com/gelenmedya/hypertask/releases).

`.github/workflows/fork-release.yml` publishes a version's section as the notes of its release, and the Settings page
shows them before an update.

## 0.3.2-fork.9 - 2026-12-27

### Fixed
- Settings, for the maintainer: the compatibility test and "Update the fork" were hidden when the GitHub sign-in had expired or GitHub refused the request. The error is now shown
- Settings, for the maintainer: one failed request to GitHub no longer stops following a compatibility test or a release being built

## 0.3.2-fork.8 - 2026-12-27

### Added
- Settings: "This fork" opens to show what changed in every release since the one you have, with a link to its release notes
- A changelog for every release of this fork

### Changed
- Settings: a new release of the original now says whether this fork already includes it or will later. The compatibility test and "Update the fork" are only shown to the maintainer, the only one who can use them

## 0.3.2-fork.7 - 2026-12-27

### Added
- Settings: the folder HyperTask runs from, at the bottom of the page. A click opens it, as it does for the folder of the saved settings
- The arrow on the Settings icon also announces a new release of this fork

### Changed
- Settings: one "Check now" button, beside the daily check, looks for releases of both this fork and the original

### Fixed
- Settings: a failed check for this fork's releases is now shown, instead of looking as if there were none

## 0.3.2-fork.6 - 2026-12-27

### Changed
- New app icon: a white heartbeat on a violet to blue tile

### Fixed
- The shortcut key always opens the installed copy, even when it was set from another one

## 0.3.2-fork.5 - 2026-12-27

### Added
- "Keep the last hour": the charts are still there after a restart. The time HyperTask was closed stays empty

### Changed
- "Advanced performance" records every chart also while its option is off, so turning an option on shows the past hour
- Memory: the composition bar moved under the bar of the last hour, and follows the time shown
- Settings: Updates come before About, the changelog of a new release opens and closes, and a failed test or update has a red cross

### Removed
- The options "One chart per processor" and "Time window": the Task Manager layout always includes both

### Fixed
- Enter presses the highlighted button in "Who is using this file?", "Search engine" and "Shortcut key"

## 0.3.2-fork.4 - 2026-12-27

### Changed
- Based on HyperTask 0.3.2
- CPU: the original's "Overall utilization" and "Logical processors" buttons choose between one chart and one per processor

## 0.3.1-fork.4 - 2026-12-27

### Added
- "Keep recording with the window closed": HyperTask stays as an icon by the clock and goes on measuring. Off by default
- Sensors: processor temperatures and voltage, and the fan of the laptops it knows, through the PawnIO driver. Off by default
- Sensors: temperature and clocks of NVIDIA graphics cards. Off by default

### Changed
- Sensors: the cards stand in the middle of a wide window

### Fixed
- The buttons in the title bar answer a click again
- Enter presses the highlighted button when Task Manager is replaced or put back

## 0.3.1-fork.3 - 2026-12-27

### Added
- "GPU engines": a chart each for 3D, copy, video decode and video encode
- "Separate reads and writes": two lines for a disk's reads and writes, and for what the network receives and sends
- "Kernel time": the share of the processor used by Windows itself. Off by default
- "Thresholds": a line at the level you choose, and a notification when it is passed for too long. Off by default
- "Zoom and navigation": drag over a chart to zoom in, and move through the last hour

### Fixed
- Enter presses the highlighted button when a process is ended; before, it ended the process even on Cancel

## 0.3.1-fork.2 - 2026-12-26

### Changed
- Power: the same layout, details under the pointer and pause as the other devices
- Settings: a turning ring shows that a check, a test or an install is going on

## 0.3.1-fork.1 - 2026-12-26

First release of this fork, based on HyperTask 0.3.1.

### Added
- A Settings page for this fork's options. With all of them off, HyperTask works as the original
- Updates: a daily check for new releases of the original, and this fork's releases installed from Settings
- "Advanced performance", a set of options for the Performance page, with:
  - "Task Manager layout": devices on the left, the chosen one large on the right, over 1, 5, 30 or 60 minutes
  - "Memory by program", "Memory composition" and "Heaviest programs"
  - "Separate graphics cards" and "One chart per processor"
  - "Details under the pointer": the figures and the heaviest programs at any moment of a chart

### Changed
- New app icon
