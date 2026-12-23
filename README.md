<p align="center">
  <img src="crates/lapiswitch-gui/assets/branding/lapiswitch.png" alt="lapiSwitch" width="96">
</p>

<h1 align="center">lapiSwitch</h1>

<p align="center">PRC ↔ ROW region conversion for Lenovo TB520FU (<code>lapis</code>) and TB522FU (<code>mojito</code>)</p>

<p align="center">
  <a href="https://github.com/corrupt3904/lapiSwitch/releases"><img src="https://img.shields.io/github/v/release/corrupt3904/lapiSwitch?include_prereleases&amp;label=release" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="GPL-3.0-or-later"></a>
  <a href="https://github.com/corrupt3904/lapiSwitch/releases"><img src="https://img.shields.io/badge/Download-2ea44f?logo=github" alt="Download"></a>
  <a href="https://corrupt3904.github.io/lapiSwitch/en/"><img src="https://img.shields.io/badge/User%20guide-0078D6?logo=readthedocs&amp;logoColor=white" alt="User guide"></a>
</p>

<p align="center">
  English · <a href="README.ko.md">한국어</a>
</p>

lapiSwitch is an unofficial Windows tool developed for researching and experimenting with **PRC (China) ↔ ROW (global)** region conversion on the **Lenovo TB520FU** (codename `lapis`, Yoga Tab Plus) and **TB522FU** (codename `mojito`).

lapiSwitch is an **independent tool based on [LTBox](https://github.com/miner7222/LTBox) by [@miner7222](https://github.com/miner7222)**.

It backs up, updates and verifies DeviceInfo in TWRP, restores the original GPT and Recovery, and installs official firmware for the selected region.

> [!WARNING]
> **Read before use**
>
> - Firmware and region changes can cause **boot failure (bricking), device damage or data loss**. Recovery is not guaranteed.
> - **Changing the region requires a firmware installation, which always factory-resets user data**, including apps, photos and accounts stored on the tablet. A DeviceInfo edit that keeps the region installs no firmware and keeps user data.
> - Wrong values in DeviceInfo security/structure fields can prevent booting or change the security state.
> - Modifications **may void the manufacturer's warranty or affect repair and support eligibility**, depending on the applicable terms and law.
> - **Do not flash with QFIL, even if the device no longer boots.** It can make recovery harder. Try **Resume** or **Restore original** in the app first; if that does not work, keep the logs and backups and ask for help.
>
> Back up personal files separately and retain the original backups and logs created by the app. Understand the procedure and risks before starting, and keep USB connected throughout the operation.

The software is provided **“AS IS,” without warranty**, to the extent permitted by applicable law. Developers and contributors disclaim liability for device damage, data loss and other losses arising from its use or inability to use it, except where liability cannot lawfully be excluded. See Sections 15–16 of [LICENSE](LICENSE).

## Features

- **DeviceInfo editing** (in **Advanced tasks**) — edit every field of the DeviceInfo structure map read in TWRP, including region, rollback indices and security/structure fields. Inputs must match each field's type and size, and the change list is reviewed before writing. A region change requires selecting and checking that region's firmware folder and then installs it with a data reset; without a region change the original configuration is restored and the tablet just reboots.
- **Guided firmware flashing** — firmware folder check (region read from vendor_boot), country code and rollback choices, and a final check.
- **Simple firmware flashing** (in **Advanced tasks**) — write a firmware package as it is, like LTBox's simple flash: the model, region, rollback index and signature are **not** checked and no backup is made. Whether user data is erased depends on the package. Firmware that does not match the device can stop it from booting.
- **Advanced tasks** — besides DeviceInfo editing and simple firmware flashing, four of LTBox's advanced tools: image inspection (AVB information), conversion of encrypted `.x` files to XML, partition dump and partition flash (write or erase). The partition tasks read the partition list in EDL and handle only the partitions you choose. A partition flash does **not** check the model, image contents or signatures and makes no backup.
- **DeviceInfo dump** — read DeviceInfo in TWRP and save the 4096 bytes (`DeviceInfo.bin`) with an `info.json` in a `DeviceInfo_Dump_<model>_<unix time>` folder under a location you choose; nothing is written and the original configuration is restored automatically.
- **Device monitoring** — ADB, Fastboot and EDL status on the **device card** page (top of the navigation), with driver checks and supported installation options.
- **Backup and verification** — original partition backups and full 4096-byte DeviceInfo readback verification after writing.
- **Conversion options** — country code selection and rollback index reset (default) or preservation. With preservation, a firmware whose rollback indices are lower than the values stored in DeviceInfo opens a prompt in TWRP: reset them to 0 and continue, or cancel and automatically restore the original configuration.
- **Saved progress** — resume and original-configuration restore, subject to the saved state and verified backup evidence.

Interface languages: 한국어, English, 简体中文, 日本語 and Русский. The interface follows the Windows 11 style with light and dark themes (default: follow Windows).

## Supported configuration

| Item | Requirement |
|---|---|
| Host OS | **Windows x64 only** |
| Tablet | **Lenovo TB520FU (`lapis`)** and **TB522FU (`mojito`)**; other models are blocked |
| Installed PRC firmware | TB520FU: `ZUXOS_1.5.10.186` or earlier; preceding PRC ZUI builds are also allowed · TB522FU: build date 2026-11-25 (`…261125C`) or earlier |
| Installed ROW firmware | TB520FU: `ZUI_18.5.10.037` or earlier · TB522FU: build date 2026-10-20 (`…261020W`) or earlier |
| Installation package | Unpacked official firmware matching the **target region** |
| Connection | Reliable USB cable, adequate battery charge and internet access for required downloads |

Per-device values (model, version limits, TWRP, country-code location and DeviceInfo field map) live in [`devices/`](devices/README.md). The version limits above apply to firmware **already installed on the tablet**. The app checks the selected installation package separately. Identified stock firmware above these limits blocks conversion. If the stock version or region cannot be identified, the app warns about a possible custom ROM, GSI or test build and requires an explicit choice to continue. Connection waits in STEP 5 and STEP 7 allow stopping after 30 seconds and time out after 3 minutes, preserving the saved state. Check the [release notes](https://github.com/corrupt3904/lapiSwitch/releases) for the validation scope and limitations of each prerelease.

## Getting started

See the [user guide](https://corrupt3904.github.io/lapiSwitch/en/) for every screen, step by step.

1. Download the Windows ZIP and its `.zip.sha256` checksum from [Releases](https://github.com/corrupt3904/lapiSwitch/releases). Verify the checksum, then extract the ZIP. At startup the app looks for a newer release on GitHub. Only when you press **Update** does it download that release, check its SHA-256, replace itself and restart (Windows).
2. Run `lapiSwitch.exe`. Follow the app's USB driver guidance and install supported drivers if required.
3. Boot the tablet to Android, enable USB debugging and connect it. Confirm its model and connection state on the **device card** page (top of the navigation) and approve the USB debugging prompt. Conversion starts from ADB (or EDL); it cannot start from Fastboot.
4. Select **Advanced tasks → Edit DeviceInfo** and choose the EDL loader. Once DeviceInfo is read in TWRP, change values in the editor, review the changes and apply. For a region change, choose that region's firmware folder in the editor. To flash firmware directly, select **Firmware flashing (Region change)** and choose the firmware folder; the target region is read from its vendor_boot DTB. Then choose the country code and rollback handling and review the final check.
5. Keep USB connected and follow the reboot prompts until the operation finishes.

The workflow is **checks and backups → TWRP / DeviceInfo update and verification → original configuration restore → firmware installation (region changes only) → reboot**. Cancelling in the editor leaves DeviceInfo unchanged and restores the original configuration automatically.

TWRP is downloaded separately from the pinned [TB520FU release `v3.7.1_16-20261107`](https://github.com/lenovo-sm8650/android_device_lenovo_TB520FU-twrp/releases/tag/v3.7.1_16-20261107) or [TB522FU release `TWRP-3.7.1_16`](https://github.com/lanweikayu/android_device_lenovo_TB522FU/releases/tag/TWRP-3.7.1_16). Its size and SHA-256 are checked on every use.

## Backups and recovery

The default data location is `%LOCALAPPDATA%\lapiSwitch`:

| Contents | Location |
|---|---|
| Operation logs | `logs` |
| Original backups | `backup\firmware_flashing` (firmware flashing), `backup\DeviceInfo_Write` (DeviceInfo editing), `backup\DeviceInfo_Dump` (DeviceInfo dump) |
| Settings | `preferences.json` |
| Run record (resume and restore) | `state.json`, `history` |

Change the log and backup folder under **Settings → Logs and backup location**; settings and the run record always stay in `%LOCALAPPDATA%\lapiSwitch`. Keep the complete backup folder and saved records together.

Use **Restore original** in the navigation to restore the backed-up GPT, Recovery and vendor_boot configuration and, when DeviceInfo was changed, the complete original DeviceInfo. It only undoes a run that stopped partway: the backup of a run that finished or started installing firmware is refused. **This does not roll back the entire installed firmware.**

Resume and restore depend on the available evidence. If the DeviceInfo write result cannot be established or backup verification fails, the app may refuse automatic recovery.

Backups and saved runs from earlier app versions cannot be opened by this version. Finish or restore any interrupted run with the version that created it before updating.

## Build from source

Install [Rust through rustup](https://rustup.rs/) and Visual Studio Build Tools with **C++ build tools and a Windows SDK**. The repository pins Rust **1.95.0** in [`rust-toolchain.toml`](rust-toolchain.toml).

Run from the repository root:

```powershell
cargo build --release --locked -p lapiswitch-gui
```

The executable is `target\release\lapiSwitch.exe`. Close any running copy before rebuilding.

For a preview without connecting to a device:

```powershell
cargo run --locked -p lapiswitch-gui -- --demo
```

See [`tools/deviceinfo/README.md`](tools/deviceinfo/README.md) for the Android helper and its validation scope.

Supported-device data (model names, firmware checks, accepted installed firmware, TWRP and the DeviceInfo field map) lives in per-device files under [`devices/`](devices/README.md); the build validates and embeds them.

## Credits

- **[LTBox](https://github.com/miner7222/LTBox) · [avbtool-rs](https://github.com/miner7222/avbtool-rs)** — [@miner7222](https://github.com/miner7222)
- **[TWRP](https://twrp.me/)** — TeamWin · [TB520FU build](https://github.com/lenovo-sm8650/android_device_lenovo_TB520FU-twrp/releases/tag/v3.7.1_16-20261107) by [@wnduddld0513](https://github.com/wnduddld0513) · [TB522FU build](https://github.com/lanweikayu/android_device_lenovo_TB522FU/releases/tag/TWRP-3.7.1_16) by lanweikayu
- **Others** — [qdlrs](https://github.com/qualcomm/qdlrs), [flag-icons](https://github.com/lipis/flag-icons), [Noto Sans KR](https://github.com/notofonts/noto-cjk), [iced](https://github.com/iced-rs/iced), [Rust dependencies](Cargo.lock)

## License

lapiSwitch is an independent project based on LTBox and licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE). It is not an official Lenovo product.

Third-party components retain their respective licenses. Open **Settings → Open-source licenses → View licenses** to read the included notices and license texts offline, including the TWRP / TeamWin entry and its source references. GUI asset provenance is documented in [`crates/lapiswitch-gui/assets/README.md`](crates/lapiswitch-gui/assets/README.md).

Product names and trademarks belong to their respective owners.
