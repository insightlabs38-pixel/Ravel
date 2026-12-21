# Run the Ravel package

Extract this archive and open a terminal in the extracted `ravel`
directory. The executable runs without Python. The included offline
demonstration requires Python 3.11 or later; it does not require
a source checkout, Git, Rust, Docker, network access, or credentials.

## Linux and macOS

```sh
./ravel --version
./ravel --json build-info
python3 ./portable_demo.py ./ravel
```

## Windows PowerShell

```powershell
.\ravel.exe --version
.\ravel.exe --json build-info
py -3 .\portable_demo.py .\ravel.exe
```

If Python is on PATH but the Windows Python launcher is missing, use
`python .\portable_demo.py .\ravel.exe` instead. The demonstration
creates only temporary fixtures. It switches native branches, composes
independent repositories, and verifies a historical file and whole
Project recovery after the original repositories are unavailable.

Compare the release's checksum file with the archive before extraction,
then compare the manifest's source revision, version, target, and
features with `build-info`. Compiled features do not install or
authorize an execution provider. Read `LICENSE` and
`THIRD_PARTY_NOTICES.txt` for redistribution terms and attributions.
