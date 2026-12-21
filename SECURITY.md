# Security Policy

RustPaper runs local wallpaper content behind your desktop, so we take path handling, script isolation and package parsing seriously.

## Supported versions

| Version | Supported |
| --- | --- |
| 0.1.x | Yes |
| Older / unversioned builds | No |

## Reporting a vulnerability

Please **do not open a public issue** for security problems.

Use GitHub's private vulnerability reporting on this repository:

1. Go to the [Security tab](https://github.com/singhameek/RustPaper/security).
2. Choose **Report a vulnerability**.
3. Include the affected version/commit, Windows version, reproduction steps, and the impact you expect.

If private reporting is not available to you, open a minimal issue asking the maintainer to enable a private channel, without disclosing exploit details.

This is a volunteer project, so responses are best-effort. We aim to acknowledge reports within a few days and to credit reporters in the fix notes unless you prefer otherwise.

## In scope

- Escaping the wallpaper folder or library folder through `project.json`, `scene.json` or `.pkg` entry paths (for example `..`, absolute paths, drive prefixes, symlinks).
- Out-of-bounds reads, panics or unbounded allocation when parsing a hostile `.pkg` or `project.json`.
- Web wallpapers navigating outside their own folder, opening new windows, or reaching local files they should not.
- Privilege escalation: RustPaper should run as the logged-in user and never require administrator rights.
- Any way wallpaper content could execute arbitrary native binaries (application wallpapers must stay rejected).

## Out of scope

- Vulnerabilities in Windows, GPU drivers, Media Foundation codecs or third-party fonts.
- Bugs that require the attacker to already run code as the same user.
- Denial of service caused by intentionally huge but valid media files on your own machine.
- The known limitation that web wallpapers and scene packages are only as safe as their parsers; please still report parser crashes or path escapes.

## Security model and current posture

- **No network access at runtime.** RustPaper has no telemetry, update check or account system.
- **No elevation.** The host, UI and CLI run with normal user privileges.
- **Local library only.** Imports copy files into `%APPDATA%\RustPaper\library` (or `RUSTPAPER_HOME`) and never overwrite existing folders.
- **Path checks.** Project paths and package entry paths are rejected if they are absolute, contain `..`, colons, control characters, trailing dots/spaces or Windows device names, or otherwise escape their root. Content and preview files are canonicalized and symlinks that resolve outside the wallpaper folder are rejected. Extraction re-validates every path and refuses to overwrite existing files.
- **Resource limits.** `.pkg` entries are read with checked arithmetic and a 512 MiB per-entry cap; scene JSON is capped at 16 MiB with bounded layer/effect counts; textures are limited by dimension and a per-scene memory budget; web images, canvases and glyph caches have pixel/memory budgets; the web DOM node arena is capped at 262,144 nodes; config and `project.json` reads are size-capped.
- **Web isolation.** Web wallpapers run in a built-in pure-Rust engine, not a system browser or WebView2. There is no network API, no navigation, no new windows and no WebGL. Local images, stylesheets and scripts are only loaded from inside the wallpaper folder; paths and symlinks that escape it are rejected. Page scripts run with bounded loop/recursion limits in the embedded Boa engine.
- **Application wallpapers are rejected** during validation and import.
- **Release builds** use fat LTO, abort-on-panic and stripped symbols.

Repository settings for this release:

- **Dependabot alerts:** enabled.
- **Secret scanning alerts:** available on the public repository (no alerts at release time).
- **Branch protection for `main`:** not applied yet. The connected GitHub app could not edit branch protection rules. The owner must add a rule for `main` that requires a pull request review, blocks force pushes and deletions, and requires conversation resolution.
- **Secret scanning push protection, Dependabot security updates, private vulnerability reporting:** not changed or verified. Enable them in the repository settings under **Security**.

## Dependency and disclosure notes

- RustPaper bundles no Wallpaper Engine assets and does not download wallpaper content.
- When reporting a problem, please avoid attaching proprietary workshop packages; a minimised synthetic `.pkg` or `project.json` is ideal.
