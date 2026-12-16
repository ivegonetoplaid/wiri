A build of the wiri fork at [ivegonetoplaid/wiri](https://github.com/ivegonetoplaid/wiri), on top of upstream [wiri 0.3.0](https://github.com/jolionlands/wiri/releases/tag/v0.3.0). It is not an upstream release. Wiri itself reports `0.3.1-fork.1`; the installer and Installed Apps show `0.3.1.1`.

## Changes since upstream 0.3.0

- Wiri has an icon: the programs, the tray and the Settings window show it.
- A crash or a failed start is written to the log, with its reason and chain of calls.
- The crash message can show and copy the chain of calls. `wiri.pdb` ships beside `wiri.exe` for it.
- "Wiri is still starting" closes itself when startup finishes.
- Focusing a column shows the whole window, even one wider than its column.

## Files

- `WiriSetup-0.3.1.1-x64-<commit>.exe`: per-user installer. It installs to `%LOCALAPPDATA%\Programs\Wiri` with Start menu entries, and needs no administrator rights. See [Windows setup](https://github.com/ivegonetoplaid/wiri/blob/main/docs/WINDOWS-SETUP.md).
- `WiriSetup-0.3.1.1-arm64-<commit>.exe`: the same for Windows on Arm.
- `wiri-<tag>-<target>.zip`: the portable programs, for x64 and Arm.
- `SHA256SUMS` and one `.sha256` file per download.

## Unsigned

These files are not code-signed. Windows SmartScreen may warn before the first start. Check a download before you run it:

```powershell
# The hash must match the line for this file in SHA256SUMS.
(Get-FileHash .\WiriSetup-0.3.1.1-x64-<commit>.exe -Algorithm SHA256).Hash.ToLower()
```

GitHub Actions built every file from this repository and attested it. Check that with the [GitHub CLI](https://cli.github.com/):

```
gh attestation verify WiriSetup-0.3.1.1-x64-<commit>.exe --repo ivegonetoplaid/wiri
```
