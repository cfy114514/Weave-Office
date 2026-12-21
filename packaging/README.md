# Desktop packages

## Manual builds on GitHub

The [Build installers workflow](../.github/workflows/build-installers.yml) runs on manual
dispatch only. It builds three Windows installers, a Windows x64 ZIP, two macOS disk
images and two Linux archives. The jobs use the version in the root Cargo manifest,
the pinned Rust toolchain and the checked font and translation inputs. Windows runners use
MSVC directly. Linux builders can still use `cargo-xwin` as described below.

To test packaging, choose **Actions → Build installers → Run workflow**. Leave
`attach_to_draft` unchecked to keep the files in the run's artifacts for seven days.
Each Windows installer is downloaded to a fresh runner. Windows Server runs the x64 and
x86 installers, and Windows 11 on ARM runs the ARM64 installer. The tests install the
application, create a DOCX, check its ZIP entries, then reinstall and uninstall.
They check that the document and a separate user file under the installation directory
survive, and that bundled notices are removed. The Windows build generates the list
of notices to uninstall directly from the files staged for that package.
The x64 job in the release repository also checks the hashes of the official
v0.1.5 installer and program, upgrades that installation in place, verifies the
new executable against the ZIP, and checks the user file again after uninstall.
Both macOS jobs mount the disk image read-only, verify the ad-hoc signature
and create a DOCX. The Linux jobs extract the archive and create a DOCX.
Each Linux and macOS build runs on the corresponding CPU architecture and
tests native file exchange, rollback and text encoding before packaging.

Before packaging Windows x64, the build runs selected library tests,
`host_integration` and `hosted_views` in release mode on Windows. They include a
Windows sharing violation test covering all seven editors, conflict and retry
checks, recovery, tab search and in-memory egui rendering with accessibility enabled.
The text tests exercise rapid typing, mixed line endings, lossy legacy encodings
and closing a document in the same frame as the last edit.
For local Windows x64 builds, pass `--test-host` to `scripts/build-windows-app.py`.

MSVC builds delay-load `Windows.Data.Pdf.dll`. The print spooler checks the system
copy for `PdfCreateRenderer` before submitting a job. Opening and exporting files
can work on systems missing that component. The Windows x64 build checks that
the system entry point is available on its runner without sending a print job.

For Windows x64 the installer and ZIP use the same executable and licenses.
The Windows job compares every extracted file to the installed copy and runs
the file checks on both programs. To use the ZIP, extract the entire folder and
launch `weave-office.exe`. It uses the same per-user settings as the installed app.

The [window checks](../scripts/smoke-window.py) launch the application with
`--smoke-startup` on Windows x64 and on both macOS and Linux architectures.
Each launch renders three frames and exits through normal close handling.
The checks use fresh profiles with Chinese directory names. They verify
first-run settings and reload a custom theme, scale and language. On Windows
and Linux they also confirm that new preferences take precedence after
migration and leave the old settings intact. Windows covers both a defined
`HOME` and the temporary directory used by v0.1.5 when `HOME` is absent.
The Windows x64 job places a pinned, SHA-256 verified Mesa software OpenGL
driver next to a disposable copy of the extracted program. The driver stays on
the test runner. Linux uses Xvfb. To check a local build from a desktop session,
run `python3 scripts/smoke-window.py PATH_TO_WEAVE_OFFICE`.

Each platform runs [the same file checks](../scripts/smoke-release.py) against
the installed, mounted or extracted executable. These check redirected UTF-8 JSON,
spreadsheet cell coordinates in the saved XML, sparse data up to XFD1048576,
failed batches, writer locks, UTF-16 text edits, paragraph styles, presentation XML, PDF
creation and failed export rollback.
Run them locally with `python3 scripts/smoke-release.py PATH_TO_WEAVE_OFFICE`.

To prepare a release, create a draft named `v<version>` with its target set
to the full commit SHA at the head of the default branch. Fill in the release notes
and leave the assets empty. Check the body on GitHub. The upload job rejects blank
notes and file placeholders beginning with `@`. Run the workflow from that branch
with `attach_to_draft` checked. After all checks pass, a separate job verifies the draft
target and uploads the eight packages and `SHA256SUMS.txt`. It cannot replace existing assets
or publish a release. Review the checksums, signing status and platform limitations before
publishing the draft.

## Local Linux packages

On an x86-64 or ARM64 Linux machine with Python 3.11 or newer and the pinned Rust toolchain,
use the matching architecture and an empty output directory outside the source tree.
The script prepares the inputs, checks the executable's ELF header and version, and includes
font and translation notices alongside the application.

~~~sh
work=$(mktemp -d)
python3 scripts/build-release.py --arch x64 --work "$work/build" --output "$work/packages"
~~~

On a native ARM64 host, use `--arch arm64`. The release jobs use Ubuntu 24.04. The executable
links to system libraries, so check glibc compatibility before distributing to older systems.

## Local macOS and Windows installers

These local instructions cover two macOS disk images (`arm64`, `x64`), the Windows x64 ZIP
and three Windows NSIS installers (`x64`, `arm64`, `x86`). All builds use the root Cargo version and the same
locked dependencies, pinned fonts, translations and bundled attribution.

On the Mac, use Python 3.11 or newer. Prepare the inputs below, install both Rust
targets and prefetch the target-specific dependencies before invoking the offline bundle builder.

```sh
export WEAVE_DEV_VOLUME=/Volumes/MyDrive
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo fetch --locked --target aarch64-apple-darwin --target x86_64-apple-darwin
python3 scripts/build-macos-app.py --target aarch64-apple-darwin --output "$WEAVE_DEV_VOLUME/DevCache/WeaveOffice/packages/arm64/Weave Office.app"
python3 scripts/build-macos-app.py --target x86_64-apple-darwin --output "$WEAVE_DEV_VOLUME/DevCache/WeaveOffice/packages/x64/Weave Office.app"
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["package"]["version"])')
packages="$WEAVE_DEV_VOLUME/DevCache/WeaveOffice/packages"
for arch in arm64 x64; do
  python3 scripts/package-macos-dmg.py --app "$packages/$arch/Weave Office.app" \
    --output "$packages/WeaveOffice-$version-macos-$arch.dmg"
done
```

### Native Windows x64

Use PowerShell from the repository root with Python 3.11 or newer, Git, the
pinned Rust MSVC toolchain, Visual Studio C++ build tools, the Windows SDK,
LLVM (including `llvm-rc`), NASM and NSIS on the build machine. Start with
a checkout that preserves LF line endings. The following command prepares
the pinned inputs, runs the host tests and produces the installer and ZIP
in a fresh directory under the current user's temporary folder.

```powershell
$work = Join-Path $env:TEMP ("weave-build-" + [guid]::NewGuid())
rustup target add x86_64-pc-windows-msvc
python scripts/build-release.py --arch x64 --work "$work\build" --output "$work\packages"
Get-ChildItem "$work\packages"
```

### Cross-compiling Windows packages on Linux

Use Rust 1.95.0, `cargo-xwin`, LLVM/Clang and NSIS. Put the prepared
`craft-fonts`, `craft-i18n` (including Git metadata for revision checks) and
`weave-document-fonts` directories in an external `inputs` folder. Set
`build_dir` to its parent and run the following from the repository root.

```sh
export PATH="$HOME/.cargo/bin:$PATH"
export RUSTUP_TOOLCHAIN=1.95.0
rustup target add x86_64-pc-windows-msvc aarch64-pc-windows-msvc i686-pc-windows-msvc
build_dir=/path/to/weave-office-release
python3 scripts/build-windows-app.py \
  --inputs "$build_dir/inputs" \
  --target-dir "$build_dir/target" \
  --output "$build_dir/installers"
```

Use `--arch x64`, `--arch arm64` or `--arch x86` to build a subset, and `--offline`
after the dependencies have been fetched. The script verifies the font and catalog
inputs, statically links the MSVC runtime, verifies each application's PE machine
type, and packages the executable and attribution. Release executables use the
Windows GUI subsystem, so starting the app opens no console window; command-line
verbs (`weave-office help`) still write to a redirected or piped output, or to the
console they were typed into. `build.rs` embeds `assets/app-icon/weave-office.ico`
and version information with `llvm-rc` (`WEAVE_REQUIRE_WINRES=1` makes a missing
resource compiler an error), and the same icon is used by the installer, the
uninstaller and the Start menu shortcut. Regenerate the `.ico` and the 256 px window
icon from the approved master with `python3 scripts/generate_windows_icon.py`
(requires Pillow). Installers install for the
current user, add a Start menu shortcut and register an uninstaller without
requiring administrator privileges or changing file associations. Existing user
documents and settings are preserved on uninstall. Use a dedicated `XWIN_CACHE_DIR`
and a valid `clang-cl` on `PATH` if sharing a machine with other builds. Parallel
build processes need separate target directories and `XWIN_CACHE_DIR` paths, since
`cargo-xwin` replaces its compiler symlink on startup. The x86 build explicitly
enables SSE2 for Clang's native C/C++ compilation, as required by AWS-LC.

For signed releases, pass `--sign-identity "Developer ID Application: …"` to the
macOS builder, notarize and staple the resulting application, then package, sign,
notarize and staple the DMG. Windows accepts `--sign-command` (or
`WEAVE_WINDOWS_SIGN_COMMAND`) as a JSON object with `cmd` and an `args` list;
`%1` is replaced with the file to sign. It signs the application before packaging
and uses NSIS finalizers to sign both the uninstaller and the finished installer.
This also supports a private SSH signing relay while credentials remain on the Mac.

Before publishing, run the existing workspace tests, check each executable's
architecture and dependencies, verify the DMGs, and smoke-test installation,
launch and uninstall on available runtimes. Document untested architectures and
OS versions in the release notes. Include all distributed packages in `SHA256SUMS.txt`.
The default macOS build is ad-hoc signed and not notarized; Windows installers
are unsigned unless a signing command is supplied. Windows packaging requires
Python 3.11 or newer for `tomllib`.

## Native macOS bundle details

Run from a macOS machine with Rust 1.95.0 and Python 3:

```sh
python3 scripts/build-macos-app.py
```

The default output is `$WEAVE_DEV_VOLUME/DevCache/WeaveOffice/target/bundle/Weave Office.app` (derived from Cargo metadata). Use `--debug` for the dev profile, or `--output /path/to/Weave Office.app` for another destination. Existing destinations are rejected by default. To rebuild the same app path, pass `--replace`; this only replaces a regular `.app` bundle whose `Contents/Info.plist` has `CFBundleIdentifier` set to `local.weaveoffice.desktop`. The new bundle is fully built and signed in a temporary directory beside the destination before replacement. If installation fails, the script restores the old bundle; if that restoration itself fails, it leaves the old bundle in a named backup beside the destination and prints its path. Cargo runs with `--locked --offline`; dependencies must already be cached.

For development, use the same external-cache check before Cargo commands:

```sh
python3 scripts/cargo.py build
python3 scripts/cargo.py test
python3 scripts/cargo.py run -- --help
```

Both scripts require the external volume named by `WEAVE_DEV_VOLUME` (its mount point, e.g. `/Volumes/MyDrive`) to be mounted and the effective Cargo target directory to resolve inside that volume. A missing volume or a `CARGO_TARGET_DIR` override pointing elsewhere fails before compilation. The machine-local `.cargo/config.toml` provides the default target directory; the scripts do not change global Cargo settings.

Both scripts also require the pinned open fonts at `$WEAVE_DEV_VOLUME/DevCache/WeaveOffice/inputs/craft-fonts` and the Word document serif at `$WEAVE_DEV_VOLUME/DevCache/WeaveOffice/inputs/weave-document-fonts`. Prepare them once with `python3 scripts/prepare-fonts.py` and `python3 scripts/prepare-document-fonts.py`. Every build, test and run verifies the craft-fonts checkout revision, clean state, manifests, font SHA-256 values and OFL notices. It also verifies the document serif's fixed manifest, OTF SHA-256 and OFL SHA-256 before setting the corresponding absolute Cargo input paths. Missing or invalid fonts stop the command with a preparation hint; see [font input details](../docs/fonts.md).

WordCraft's Simplified Chinese interface also requires the pinned translation catalogs at `$WEAVE_DEV_VOLUME/DevCache/WeaveOffice/inputs/craft-i18n`. Prepare them with `python3 scripts/prepare-i18n.py`. Both scripts verify the pinned revision, clean checkout, licenses and Chinese catalogs, then set absolute `CRAFT_I18N_DIR` and `CRAFT_I18N_REQUIRED=1` for Cargo. Missing or invalid catalogs stop the command with a preparation hint; see [translation input details](../docs/i18n.md).

The bundle contains a copied executable, an `Info.plist` registering DOCX, XLSX, PPTX and PDF as editable document types, and upstream, embedded-font and translation licenses and attribution in `Contents/Resources/licenses`. Font binaries and translation catalogs are compiled into the executable; they are not copied as separate bundle files. The font and translation notices record their pinned source commits, including the document serif. The bundle receives a local ad-hoc code signature and passes `codesign --verify --strict` before installation. Copy the finished `.app` to a local disk to run it without the external volume mounted. The script does not install the app, change default handlers, notarize it, or include upstream brand assets. macOS 11.0 is the declared minimum; actual compatibility should be checked on the oldest supported machine before distribution.

`CFBundleLocalizations` declares `en` and `zh-Hans`, matching the two interface languages handled by the application. This lets AppKit choose supported native-panel localization using the system's language preferences. The Chinese-system GUI check confirms that Open and Save As use native Chinese labels after this declaration; the panels themselves remain AppKit components.

Original app and document icons are rendered from the vector artwork in `scripts/macos-icons.swift`. Generate their `.icns` files with `python3 scripts/generate_macos_icons.py`; the generator keeps intermediate iconsets under `$WEAVE_DEV_VOLUME/DevCache/WeaveOffice/macos-icons` and checks that the cache remains on the external volume. The bundle builder runs this generator, includes `WeaveOffice.icns`, `WeaveWord.icns`, `WeaveSheet.icns`, `WeaveSlides.icns` and `WeavePDF.icns` in `Contents/Resources`, and sets `CFBundleIconFile` and each document type's `CFBundleTypeIconFile`. `iconutil` validates the generated 10-size iconsets; no third-party artwork is bundled.

On 2026-11-02, the optimized release bundle at `~/Applications/Weave Office.app` was updated to arm64 Mach-O UUID `1964B381-ECC0-3DF0-B7A0-E83FD1D70A51`. It retains the font-preview and modal/batch-open fixes and adds shared immutable font storage. The bundle is 242,432,022 bytes, down from 407,542,358 bytes (40.5%); the 58 audited font files each appear exactly once. The root release profile strips symbols while retaining unwind guards, and the host selects only Glow; standalone PdfCraft retains WGPU by default. The first full release rebuild took 13m25s; the cached installation build took 1.23s. Build products and large font/translation inputs remained on the external volume. Strict code-signature verification passed. This exact binary opened five mixed documents while Seatbelt denied reads from the external volume, source/reference repositories and other office suites; a held rerun displayed all four types and exited normally with code 0. Copied documents and the custom settings file remained unchanged. An earlier detached test process exited without a captured return code; its cause was not established and is retained in the acceptance record. This is a local ad-hoc signed build. Network isolation, public distribution signing, notarization, fresh-machine installation and minimum-OS compatibility remain unverified.

On 2026-11-01, an empty target at `$WEAVE_DEV_VOLUME/DevCache/WeaveOffice/rebuild-20261101/target` built the complete `weave-office` binary with `--locked --offline -j3` in about 5m 28s. The resulting executable reported `Weave Office 0.1.0`; the later application-menu update also rebuilt there successfully. This reuses downloaded Cargo sources and verified font/translation inputs, but no previous compilation artifacts in that target. It does not claim a fresh-machine installation or minimum-OS check. See [acceptance evidence](../docs/acceptance.md).
