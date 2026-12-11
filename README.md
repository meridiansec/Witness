# Witness

**A local-first desktop toolkit for web security testing.**

![Version](https://img.shields.io/badge/version-1.0.0-34d399)
![Platforms](https://img.shields.io/badge/platform-macOS%20%7C%20Windows%20%7C%20Linux-6366f1)
![License](https://img.shields.io/badge/license-AGPL--3.0-34d399)

[Website](https://meridiansecuritylabs.com/witness) · [Documentation](https://meridiansecuritylabs.com/witness/docs) · [Changelog](https://meridiansecuritylabs.com/witness/changelog) · [Privacy](https://meridiansecuritylabs.com/witness/privacy)

![Witness](.github/assets/witness_launch.png)

Witness sits between your browser and the application you are testing. It captures every request and response, lets you pause and change them, replay them, fuzz them, and keep track of what you find, all in one desktop app. Everything stays on your machine: no account, no cloud, no telemetry.

> Use Witness only against systems you own or are explicitly authorized to test.

## Features

**Capture and explore**

- **Intercepting proxy** captures HTTP, HTTPS, HTTP/2 and WebSocket traffic, and lets you pause, edit, forward or drop any request or response.
- **History** keeps every exchange in full and lets you search it by host, method, status, content type, headers or body, with regex support.
- **Site Map** builds a live tree of every host, path and endpoint you have visited.
- **Scope** keeps interception, filters and scans focused on the targets you are allowed to test.
- **Match and replace** rewrites headers, bodies and parameters automatically as traffic passes through.

**Test**

- **Replay** lets you edit and resend any request in tabs, with every version you sent kept for later.
- **Fuzz** sends payload variations into the positions you mark, with four attack modes, built-in payload generators and processing rules.
- **ID+** stores user identities (cookies, headers, tokens) so you can send the same request as different users and spot access-control bugs. Identities are organised into groups, each one logical unit of the target, such as the tenants Corp A and Corp B, so you can check that one never reaches the other's data.
- **Flows** chain multi-step sequences such as sign up, log in, then act, carrying tokens and IDs from one response into the next request, and can run once per identity.

**Analyze and organize**

- **Decoder** chains encode, decode, hash and format steps (Base64, URL, hex, HTML, Unicode, JSON, JWT) into a reusable recipe.
- **Comparer** diffs two requests or responses by character, word or line.
- **Organizer** saves interesting requests into folders with tags, notes and stages, so your findings stay in one place.
- **JScout** is an optional plugin that scans in-scope responses for endpoints, secrets, API keys, forms and source maps.

**Workspace**

- **Projects** store each engagement as a single portable `.wns` file you can save, move and reopen.
- **Guided tour** walks you through the app on first launch, with a built-in wiki for the details.
- **Signed automatic updates** keep Witness current, and can be switched to manual.

### Forge, the built-in AI assistant

Forge is an optional assistant that understands your project. Ask it about the traffic you have captured, or have it do the work: build Replay tabs, set up a fuzz run, organize findings or update scope. Every action waits for your approval unless you choose to trust it. Connect your own hosted or local model provider. Witness can also serve the same tools over a local MCP server, so Claude Code and other MCP clients can work with your project.

## Quick start

### Install

The quickest way is one command, which installs the latest release for your system:

**macOS and Linux**

```sh
curl -fsSL https://meridiansecuritylabs.com/witness/install.sh | sh
```

**Windows** (PowerShell)

```powershell
irm https://meridiansecuritylabs.com/witness/install.ps1 | iex
```

On macOS this installs **Witness** into **Applications** (or the **Applications** folder in your home folder if you can't write to the main one). On Linux it installs the AppImage into `~/.local/share/witness` and adds Witness to your application menu. On Windows it runs the installer for your user account. None of them need administrator rights. You can read [install.sh](https://meridiansecuritylabs.com/witness/install.sh) and [install.ps1](https://meridiansecuritylabs.com/witness/install.ps1) before running them.

### Download

You can also download Witness from [meridiansecuritylabs.com/witness](https://meridiansecuritylabs.com/witness) or the [latest GitHub release](https://github.com/meridiansec/Witness/releases/latest). To run it from source instead, see [Building from source](#building-from-source).

| Platform | File | Install |
| --- | --- | --- |
| macOS, Apple Silicon (M1 and later) | `Witness_<version>_aarch64.dmg` | Open it and drag **Witness** into **Applications**. |
| macOS, Intel | `Witness_<version>_x64.dmg` | Open it and drag **Witness** into **Applications**. |
| Windows 10 and 11 (x64) | `Witness_<version>_x64-setup.exe` | Run the installer. No administrator rights needed. |
| Linux (x64) | `Witness_<version>_amd64.AppImage` | Run `chmod +x` on the file, then start it. |

On macOS you can use the `.app.tar.gz` for your chip instead of the DMG (`aarch64` for Apple Silicon, `x64` for Intel): double-click it to unpack, then drag **Witness** into **Applications**. Either way, Witness updates itself the same way afterwards.

> [!IMPORTANT]
> **If you downloaded Witness in a browser, macOS or Windows will warn you about it the first time you open it.** Do this once:
>
> - **macOS:** open Witness and dismiss the "could not verify" warning, then go to **System Settings → Privacy & Security** and click **Open Anyway**.
> - **Windows:** on the "Windows protected your PC" screen, click **More info**, then **Run anyway**.
>
> You won't see the warning again, including after updates. Installing with the command above usually skips it entirely. This is not a security problem. The warning can only be removed by paying Apple and Microsoft for developer certificates, which Witness doesn't have yet. Updates are still checked against Witness's own signing key before they install.

### First launch

1. Create a project, open an existing `.wns` project, or start a temporary session.
2. Open **Settings → Certificates**, generate the CA certificate, and install `witness-ca.pem` in a dedicated browser profile.
3. Point that browser profile's proxy at Witness, which listens on `127.0.0.1:8080` by default.
4. Start the proxy from the **Proxy** tab and browse your target.
5. Watch traffic arrive in **History**, then send anything interesting to Replay, Fuzz, Decoder, Comparer or Organizer.

Use a dedicated browser profile for testing. Installing Witness's CA in your everyday profile exposes unrelated traffic to interception and storage.

## Data, privacy, and safety

- `.wns` archives are unencrypted and can contain complete requests and responses, cookies, authorization headers, tokens, personal data, notes and identity values. Protect them like the data they hold.
- The generated CA private key stays in the configured certificate directory, outside project archives.
- Forge's provider key is application-wide and is not stored in project data. It is kept in a Stronghold vault in the application data folder so that it does not sit on disk as plain text. This is not strong protection: the vault password is built into Witness, which is open source, and the vault's salt is stored next to it. Anyone or anything that can read your user account's files (malware, a backup, another person using the account) can recover the key. Treat the application data folder as sensitive, use a provider key created only for Witness with a spending limit, and revoke the key if the machine may be compromised.
- Organizer and identity exports only happen when you ask for them, and can contain sensitive values.
- The proxy listener defaults to loopback (`127.0.0.1`). Only bind it to a network interface if you intend to expose it.
- An upstream proxy can see all traffic Witness routes through it.
- A remote AI provider receives the prompts, project context, message content and tool results sent to Forge. Choose accordingly.
- Witness needs no account and has no telemetry. Apart from the two start-up requests below, it only contacts targets, upstream proxies and AI providers when you configure or start that traffic.
- Keep backups of important project archives.

#### Network requests made on start-up

Every time Witness starts, it makes two requests to `meridiansecuritylabs.com`. Both are plain GET requests with no project data, traffic, settings or user identifier. The server sees but does NOT store your IP address, the time and standard request headers.

| Request | URL | When | How to stop it |
| --- | --- | --- | --- |
| Announcements | `https://meridiansecuritylabs.com/witness/public/in-app-announcements` | When the launcher opens | It cannot be turned off yet |
| Update check | `https://meridiansecuritylabs.com/witness/latest.json` | About five seconds after start-up, then every six hours while open (retried sooner if a check fails) | Set **Settings → Updates** to **Manual only** |

The update check is redirected to GitHub, where releases are hosted, so GitHub also receives that request. When an update is installed, it is downloaded from `github.com`.

If an engagement forbids outbound connections other than to the target, block `meridiansecuritylabs.com` at the network level or firewall.

## Documentation

Start with the **Quick Tour** on the launch screen. Full guides, settings reference and keyboard shortcuts are in the [Witness documentation](https://meridiansecuritylabs.com/witness/docs).

## Building from source

### Prerequisites

- Rust stable.
- Node.js 22.18 or newer, and npm. CI uses Node.js 24.
- The [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/) for your operating system.

### Run the desktop app

```sh
npm install
npm run tauri dev
```

Tauri starts Vite on port `1420`, so stop anything else using that port first.

### Available scripts

```sh
npm run dev                 # Frontend-only Vite development server
npm run build               # Production frontend build
npm run tauri dev           # Tauri desktop development
npm run tauri build         # Tauri desktop build and bundle
npm run check               # SvelteKit sync and svelte-check
npm test                    # Frontend unit tests
npm run test:coverage       # Frontend unit tests with a coverage report
npm run check:watch         # svelte-check watch mode
npm run check:versions      # Confirm every file records the same version
npm run release -- 1.2.3    # Maintainers: set the version, commit and tag a release
```

Releases are built and signed by GitHub Actions when a version tag is pushed. See [.github/RELEASING.md](.github/RELEASING.md).

`npm run dev` is only for visual frontend work. The proxy, projects, certificates and other native features need `npm run tauri dev`.

### Project layout

```text
.
├── .github/          CI and release workflows, release guide and README images
├── scripts/release/  Version and update-signature helpers used by releases
├── src/              SvelteKit/Svelte frontend
├── src-tauri/        Rust desktop core and Tauri commands
├── static/           Application assets
├── tests/            Frontend tests and fixtures shared with the Rust tests
├── LICENSE
└── README.md
```

Key areas:

- `src/routes/+page.svelte`: application shell, toolbar, project lifecycle, workspace coordination and global shortcuts.
- `src/lib/api.ts`: typed frontend command and event bridge.
- `src/lib/components/`: workspaces and reusable viewers and dialogs.
- `src-tauri/src/ui_bridge/mod.rs`: native command surface.
- `src-tauri/src/project/mod.rs`: project and archive lifecycle.
- `src-tauri/src/proxy/`: listener, interception, upstream transports, WebSockets and match/replace.
- `src-tauri/src/repeater/`: native request execution and cancellation.
- `src-tauri/src/http/`: parsing, serialization, chunked bodies and decompression.
- `src-tauri/src/logging/`: sanitized diagnostics and the native log ring buffer.

### Verification and development checks

Frontend checks:

```sh
npm run check
npm test
npm run build
git diff --check
```

Native checks from `src-tauri/`:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test -- --test-threads=1
```

Rust tests run serially to avoid loopback-port contention between networking tests. See [tests/README.md](tests/README.md) for how the test suites are organized. Run a full smoke test with `npm run tauri dev`, since the frontend-only server cannot exercise the native command bridge.

## Technical details

Architecture, protocol support and limits.

### Architecture

- Tauri 2 desktop app with a Svelte 5/SvelteKit frontend (`src/`) and a Rust core (`src-tauri/`), connected by a typed command bridge.
- Projects are `.wns` archives holding a SQLite database, file-backed message bodies and a versioned workspace snapshot. Saves write to a temporary archive first, so an interrupted save never replaces the last complete one.
- HTTPS interception uses a locally generated certificate authority.
- The Forge provider key is stored application-wide in a Stronghold vault (see [Data, privacy, and safety](#data-privacy-and-safety) for its limits).

### Protocol support

- HTTP/1.1 with content-length and chunked bodies, including chunk extensions and trailers.
- HTTPS through CONNECT, with HTTP/2 negotiated over TLS ALPN on both the client and upstream side. Cleartext HTTP/2 (`h2c`) is not supported.
- Opportunistic HTTP/3 over QUIC for origins that advertise it with `Alt-Svc`, falling back to the normal path on failure. Not used through an upstream proxy.
- WebSocket (`ws` and `wss`) upgrades, tunneled in both directions after the handshake.
- gzip, deflate and Brotli response decompression.
- HTTP (CONNECT, optional Basic auth) and SOCKS5 (optional username/password) upstream proxies.

### Limits

| Area | Limit |
| --- | --- |
| Request or response body | 100 MiB per message |
| Fuzz run | 5,000 generated requests, or unlimited for null payloads until stopped |
| History | 100 to 1,000,000 entries (configurable) |
| Native log buffer | Latest 2,000 records |
| Workspace snapshot | 512 MiB |
| Upstream timeout | 1 to 300 seconds |
| Forge request timeout | 1 to 180 seconds, default 180 |
| Forge steps per message | 1 to 500, default 300, and at most 30 minutes |
| Organizer folders | Three nested levels below a top-level folder |

</details>

## License

Witness is licensed under the [GNU Affero General Public License v3.0](LICENSE). Built by [Meridian Security Labs](https://meridiansecuritylabs.com).
