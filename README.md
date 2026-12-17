<picture>
  <source media="(prefers-color-scheme: dark)" srcset="fsend-site/public/brand/wordmark-dark.png">
  <img src="fsend-site/public/brand/wordmark-light.png" alt="fsend" width="250">
</picture>

fsend is a peer-to-peer file transfer webapp and CLI tool.

> [!NOTE]
> `fsend-site` (the webapp) uses WebRTC for the connection. When no direct connection can be made, it falls back to a [Cloudflare TURN](https://developers.cloudflare.com/realtime/turn/) relay, which only forwards encrypted data, while the monthly allowance for it lasts. `fsend-cli` makes use of [iroh](https://github.com/n0-computer/iroh), which provides a fallback relay by default.

## Features
- **P2P File Transfer**: Directly send files between devices. The relay server only introduces the two peers - file data never passes through it.
- **Web and CLI Interface**: fsend is available as a web application and a command-line tool, and the two interoperate.
- **Resumable Transfers**: If the connection is lost, the transfer can be resumed from where it left off (see the browser support table below).
- **Files and Folders**: Send individual files and whole folders.

## Browser support

The webapp needs WebRTC, which every current browser has. What differs is
where received files are written and if transfers can be resumed.

| Save mode | Browsers | Size limit | Resume |
| ---------------- | --- | --- | --- |
| Save to folder ([File System Access API](https://developer.mozilla.org/en-US/docs/Web/API/File_System_API)) | Chromium (Chrome, Edge, Opera) | free disk space | yes |
| Save to browser storage ([origin private file system](https://developer.mozilla.org/en-US/docs/Web/API/File_System_API/Origin_private_file_system)) | Firefox, Safari | the browser's storage quota, which depends on the browser | yes |
| Download as zip | all | free RAM | no |

## Installation

### Debian and Ubuntu (apt)

```bash
sudo apt update && sudo apt install -y ca-certificates curl

sudo install -m 0755 -d /etc/apt/keyrings
curl -fsSL https://apt.fsend.sh/key.asc | sudo tee /etc/apt/keyrings/fsend.asc >/dev/null

echo "deb [signed-by=/etc/apt/keyrings/fsend.asc] https://apt.fsend.sh stable main" \
  | sudo tee /etc/apt/sources.list.d/fsend.list

sudo apt update && sudo apt install fsend
```

### Prebuilt binaries

You can download the prebuilt binaries for various platforms [here](https://github.com/maxomatic458/fsend/releases/latest).


### From source via cargo

```bash
cargo install fsend-cli
```

## Usage

### Webapp
1. Open [fsend](https://fsend.sh) in your browser.
2. Either send or receive file(s)
    * As a sender:
        1. Drag and Drop or select the file(s)/folder(s) you want to send.
        2. Share the generated code, the link, or the QR code with the receiver.
    * As a receiver:
        1. Enter the code or open the link provided by the sender.
        2. Choose how to save the files: depending on your browser, either directly to disk, in browser storage, or as a zip download.
        3. Accept the offer and the file(s)/folder(s) will start downloading.

Both tabs have to stay open during the transfer.

With **Keep Serving**, the files stay available under one code for up to 72 hours, and any number of people can download them, up to 64 at once. The page shows a key to serve under the same code again later.

### CLI

#### Sending files
```bash
$ fsend send <file_path>
Code: K7Q29XMV4P

On the other peer, run:

  fsend receive K7Q29XMV4P

or open in a browser:

  https://fsend.sh/receive#K7Q29XMV4P
```

With `--checksums` (SHA-256, or `--checksums=<ALGORITHM>`), the offer carries a checksum of every file, which the receiver can compare with published ones before accepting; every received file is checked against it.

#### Receiving files
```bash
$ fsend receive K7Q29XMV4P
```

The offer is shown before the two sides connect, so declining it shares no IP addresses.

#### Serving files
```bash
$ fsend serve <file_path>
Serving 1 entry (2.86 MiB).

Code: LOFZSWOVCV4MWYDWCCOB83B3

On the other peer, run:

  fsend receive LOFZSWOVCV4MWYDWCCOB83B3

or open in a browser:

  https://fsend.sh/receive#LOFZSWOVCV4MWYDWCCOB83B3

Anyone with the code can download the files and learns your IP address.
To serve under this code again later, run with:

  --key 7QDCESBOQI8XRAICMHCI47R90

Press Ctrl+C to stop serving.

Uploading 12.40 MiB/s | 3 receiving | 7 done | 8.42 GiB sent | 71h 12m left
```

Serving keeps the files available under one code for up to 72 hours, and every receiver gets a transfer of its own. Receivers use the code like any other. `--max-receivers` (at most and by default 64) sets how many are served at once; more are turned away until one is done. The last line keeps itself up to date.

Run `fsend serve --key <key> <file_path>` to serve under the same code again. Only whoever has the key can serve under its code. Anyone with the code can download the files and sees your IP address.

#### Config file

You can configure fsend using a config file which you can find here:
- Linux: `~/.config/fsend/config.toml`
- macOS: `~/Library/Application Support/fsend/config.toml`
- Windows: `%APPDATA%\fsend\config.toml`

### Telemetry
fsend collects minimal & anonymous usage data. This currently only includes:
- The fsend app you used to receive files (webapp or CLI)
- The amount of bytes received in a given transfer
- The type of connection used (direct or relay)

This data is anonymous and cannot be traced back to a specific user.

By default telemetry is only enabled in the webapp.
To enable telemetry in the CLI, add the following to your config file:

```toml
telemetry = true
```

## Licenses
* fsend-server, fsend-core and fsend-cli are licensed under MIT. See [LICENCE](fsend-server/LICENCE), [LICENCE](fsend-core/LICENCE) and [LICENCE](fsend-cli/LICENCE).
* fsend-site is licensed under [CC BY-NC 4.0](https://creativecommons.org/licenses/by-nc/4.0/legalcode). See [LICENCE](fsend-site/LICENCE).
* The fsend logo and the images made from it, everything in [`fsend-site/public/brand`](fsend-site/public/brand), are not covered by these licenses. All rights reserved. See [LICENCE](fsend-site/public/brand/LICENCE).

