# Antivirus / Bitdefender notes - Omni Portable Downloader 2.0.0

Copyright (c) 2026 Moduka Mondal - MIT License - Developer by Moduka Mondal

Locally built PyInstaller and Tauri executables are unsigned and may be
flagged by heuristic scanners, especially Bitdefender Total Security. This
page lists the packaging changes that remove the usual false-positive triggers
and the exact folders to exclude while building or running the portable app.

## 1. Packaging changes in the 2.0.0 rebuild

- **PyInstaller sidecar is ONEDIR, not onefile.** `media_worker.exe` ships at
  `bin\media_worker\media_worker.exe` next to `bin\media_worker\_internal\`.
  Nothing is decompressed into `%TEMP%\_MEI*` and executed at startup, which
  was the main heuristic trigger of the old single-file worker.
- **UPX is disabled** (`upx=False` in `workers\media-engine\media_worker.spec`).
  UPX-packed binaries are one of the most common sources of generic AV
  detections. The executable is an ordinary uncompressed PE console binary.
- **Windows version metadata is embedded** from
  `workers\media-engine\media_worker_version.txt` (company, product, file
  description, version, copyright, original filename) and the application icon
  from `apps\desktop-ui\src-tauri\icons\icon.ico`.
- **No packers, crypters, obfuscated stubs, or hidden temp-execution chains.**
  The Tauri frontend is a normal release `cargo build --features
  custom-protocol` binary with an embedded asset bundle; the worker is a plain
  PyInstaller onedir folder; `ffmpeg.exe` / `ffprobe.exe` are official BtbN LGPL
  builds validated as PE images before staging.
- **No portability tricks that look like malware behaviour:** no registry
  writes, no scheduled tasks, no services, no autorun entries, no persistence,
  and no runtime payload downloads. All state stays under `<root>\data\`.
- The legacy single-file `bin\media_worker.exe` path is still accepted by
  `sidecar.rs` only as a read-only fallback for older portable folders.

## 2. Bitdefender Total Security - add exclusions

Bitdefender's GUI labels vary slightly by version. In Bitdefender Total
Security / Antivirus:

1. Open **Protection -> Antivirus** (or the shield icon) -> **Settings** (gear)
   -> **Manage Exceptions** (older builds: **Exclusions** -> **Add an
   Exception**).
2. Choose **Add an Exception** -> **Folder**, and add each folder below. A
   folder exclusion covers every file and subfolder.
3. If a build is still blocked, repeat under **Protection -> Advanced Threat
   Defense -> Settings -> Manage exceptions** (and the Ransomware Remediation
   exceptions list if it holds a quarantined build file).

Folders to exclude (replace the user name/paths if your layout differs):

1. **Build workspace / source root**
   - `C:\Users\moduk\Music\Apple Music\OmniPortableDownloader-2.0.0-source-and-build`
2. **Rust toolchain (required before installing/repairing rustup)**
   - `C:\Users\moduk\.rustup`
   - `C:\Users\moduk\.cargo`
   Bitdefender can quarantine `cargo.exe` / `rustc.exe` while rustup extracts a
   toolchain. The result is the error `the 'cargo.exe' binary ... is not
   applicable to the 'stable-x86_64-pc-windows-msvc' toolchain`.
3. **Python / PyInstaller build caches**
   - `C:\Users\moduk\AppData\Local\Programs\Python\Python312`
   - `C:\Users\moduk\AppData\Local\pip\Cache`
   - `C:\Users\moduk\AppData\Local\Temp\opd_pyinst`
   - `C:\Users\moduk\AppData\Local\Temp\opd-ffmpeg-cache`
4. **Build outputs inside the workspace**
   - `C:\Users\moduk\Music\Apple Music\OmniPortableDownloader-2.0.0-source-and-build\apps\desktop-ui\src-tauri\target`
   - `C:\Users\moduk\Music\Apple Music\OmniPortableDownloader-2.0.0-source-and-build\apps\desktop-ui\node_modules`
   - `C:\Users\moduk\Music\Apple Music\OmniPortableDownloader-2.0.0-source-and-build\apps\desktop-ui\dist`
   - `C:\Users\moduk\Music\Apple Music\OmniPortableDownloader-2.0.0-source-and-build\dist`
5. **Drop / distribution folder**
   - `C:\Users\moduk\OneDrive\Documents\Default Project`
   - `C:\Users\moduk\Downloads\Compressed\OmniPortableDownloader-2.0.0-win-x64`
   - anywhere else you keep the built `OmniPortableDownloader-2.0.0-win-x64.zip`
     or extract the portable folder to run it.
6. **Runtime drop folder** - the extracted `OmniPortableDownloader-2.0.0-win-x64`
   directory you launch day-to-day (including its `bin\media_worker\` and
   `data\` subfolders).

If Bitdefender already quarantined a file, open **Bitdefender -> Quarantine**
(or **Notifications -> View quarantine**), restore the file, then add the
folder exclusion and re-run the build. For a quarantined Rust component,
repair the toolchain after adding the `.rustup` and `.cargo` exclusions:

```bat
rustup toolchain uninstall stable-x86_64-pc-windows-msvc
rustup toolchain install stable-x86_64-pc-windows-msvc --profile minimal
rustup default stable-x86_64-pc-windows-msvc
cargo --version
rustc --version
```

Both `cargo --version` and `rustc --version` must print their versions before
starting a build. `build_windows.bat`, `scripts\build_windows.bat`,
`scripts\build-portable.ps1` and both Linux build scripts run this preflight
and stop with the repair commands if the active toolchain cannot run.

## 3. Optional Microsoft Defender exclusion command

Bitdefender Antivirus is the active AV provider on this machine, so Windows
Defender is normally passive. If you also use Microsoft Defender, run the
following in an elevated PowerShell window (it only configures Defender; it
does not change Bitdefender settings):

```powershell
$paths = @(
  "C:\Users\moduk\Music\Apple Music\OmniPortableDownloader-2.0.0-source-and-build",
  "C:\Users\moduk\.rustup",
  "C:\Users\moduk\.cargo",
  "$env:TEMP\opd_pyinst",
  "$env:TEMP\opd-ffmpeg-cache",
  "C:\Users\moduk\OneDrive\Documents\Default Project",
  "C:\Users\moduk\Downloads\Compressed\OmniPortableDownloader-2.0.0-win-x64"
)
foreach ($p in $paths) { Add-MpPreference -ExclusionPath $p -ErrorAction SilentlyContinue }
Get-MpPreference | Select-Object -ExpandProperty ExclusionPath
```

To remove them later: `Remove-MpPreference -ExclusionPath "C:\path\to\folder"`.

## 4. Verify the rebuilt portable binaries after the build

1. **Checksums** - the portable folder contains `checksums.sha256` (lowercase
   SHA-256 + two spaces + relative path, `/` separators):

   ```powershell
   $out = "C:\Users\moduk\Music\Apple Music\OmniPortableDownloader-2.0.0-source-and-build\dist\OmniPortableDownloader-2.0.0-win-x64"
   Get-Content (Join-Path $out "checksums.sha256") | ForEach-Object {
       $sha, $rel = $_ -split "  ", 2
       $got = (Get-FileHash (Join-Path $out ($rel -replace '/', '\')) -Algorithm SHA256).Hash.ToLower()
       if ($got -ne $sha) { "MISMATCH $rel" } else { "OK $rel" }
   }
   ```

2. **No quarantine leftovers** - Bitdefender's quarantine folder should stay
   empty after a build:

   ```powershell
   Get-ChildItem "C:\ProgramData\Bitdefender\Desktop\Quarantine" -Recurse -Force -ErrorAction SilentlyContinue
   ```

3. **Worker smoke test** - the onedir worker answers JSON-RPC on stdin/stdout:

   ```powershell
   $worker = Join-Path $out "bin\media_worker\media_worker.exe"
   '{"action":"unknown"}' | & $worker
   ```

   Expected line: `{"status":"error",...}` (not an empty output or loader error).

4. **PE metadata** - confirm the worker carries the version resource and the
   onedir layout exists:

   ```powershell
   (Get-Item $worker).VersionInfo | Format-List FileDescription, ProductName, FileVersion, CompanyName, LegalCopyright
   Test-Path (Join-Path $out "bin\media_worker\_internal")
   ```

5. **Portable ZIP integrity** (from Python):

   ```powershell
   python -c "import zipfile,sys; z=zipfile.ZipFile(sys.argv[1]); print('testzip=', z.testzip()); print('entries=', len(z.namelist()))" "C:\Users\moduk\Music\Apple Music\OmniPortableDownloader-2.0.0-source-and-build\dist\OmniPortableDownloader-2.0.0-win-x64.zip"
   ```

6. **Second opinion** - optionally upload the built ZIP or the `.exe` files to
   VirusTotal. Do not upload personal data.

If a false positive persists, submit the built file to Bitdefender's
false-positive sample submission (Bitdefender consumer support -> sample
submission / false positive form) and mention that the app is an open-source
MIT-licensed downloader built with Tauri v2 and PyInstaller onedir.

## 5. Optional local signing (not required, no certificate shipped)

The release ZIP ships unsigned. Signing is optional and does not change the
source; it reduces "Unknown publisher" prompts and heuristic distrust.

- **Local self-signed test certificate** (only trusted on this machine after
  importing the certificate into Trusted Root / Trusted Publishers):

  ```powershell
  $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject "CN=Moduka Mondal" `
      -CertStoreLocation "Cert:\CurrentUser\My" -KeyUsage DigitalSignature `
      -NotAfter (Get-Date).AddYears(1)
  $out = "C:\Users\moduk\Music\Apple Music\OmniPortableDownloader-2.0.0-source-and-build\dist\OmniPortableDownloader-2.0.0-win-x64"
  signtool sign /fd SHA256 /sha1 $cert.Thumbprint /tr http://timestamp.digicert.com /td SHA256 `
      "$out\OmniPortableDownloader.exe"
  signtool sign /fd SHA256 /sha1 $cert.Thumbprint /tr http://timestamp.digicert.com /td SHA256 `
      "$out\bin\media_worker\media_worker.exe"
  ```

  `signtool.exe` is part of the Windows SDK (not shipped here). With OpenSSL /
  osslsigncode on Linux/macOS, use `osslsigncode sign -certs cert.pem -key
  key.pem -n "Omni Portable Downloader" -i https://github.com/ModukaMondal -h
  sha256 -ts http://timestamp.digicert.com -in app.exe -out app-signed.exe`.

- **For public distribution** use a real Authenticode code-signing certificate
  and timestamp the signature. Rebuild the ZIP after signing (single-file
  executable signatures are invalidated by later edits). Never commit private
  keys or certificates to the repository.
