# Install

filepnt has one release, the pre-release [v0.1.0-alpha](https://github.com/ls-ads/filepnt/releases/tag/v0.1.0-alpha). It is an alpha: it is rebuilt from `main` and overwritten every time a change passes CI, so expect breaking changes. `filepnt --version` names the commit it was built from and that commit's date, for example `filepnt 0.1.0-alpha (0feb417 2026-12-12)`.

## Download

Each archive holds the `filepnt` binary, `LICENSE` and `README.md`. The names stay the same across rebuilds, so a link keeps working:

| System | Archive |
| --- | --- |
| Linux x86_64 | `filepnt-v0.1.0-alpha-linux-x86_64.tar.gz` |
| Linux arm64 | `filepnt-v0.1.0-alpha-linux-arm64.tar.gz` |
| macOS Apple silicon | `filepnt-v0.1.0-alpha-macos-arm64.tar.gz` |
| macOS Intel | `filepnt-v0.1.0-alpha-macos-x86_64.tar.gz` |
| Windows x86_64 | `filepnt-v0.1.0-alpha-windows-x86_64.zip` |
| Windows arm64 | `filepnt-v0.1.0-alpha-windows-arm64.zip` |

A system whose build failed is left out of that release, and its notes name it.

Check a download against `SHA256SUMS.txt` from the same release before you run it:

```sh
sha256sum --check --ignore-missing SHA256SUMS.txt
```

On macOS use `shasum -a 256 --check --ignore-missing SHA256SUMS.txt`, and on Windows compare the output of `Get-FileHash filepnt-v0.1.0-alpha-windows-x86_64.zip` with the line in the file. Nothing is signed yet.

Unpack the archive and put `filepnt` (`filepnt.exe` on Windows) in a folder on your PATH. To register filepnt as an agent's MCP server, use its absolute path at a stable location, as scheduled jobs need too.

## Build from source

With stable Rust and a native C compiler for the bundled SQLite:

```sh
cargo install --git https://github.com/ls-ads/filepnt --locked
```

From a checkout: `cargo install --path . --locked`. Never build with the `test-trust` feature for use: it is a test seam, and a release build refuses it.
