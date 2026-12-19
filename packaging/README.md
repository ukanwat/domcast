# Packaging: open `.dcast` files with a double-click

Nothing here is signed or notarized. Details, the tested/untested matrix and the CLI
integration are in `crates/domcast-viewer/README.md`.

| OS | files | status |
|---|---|---|
| macOS | `macos/build-app.sh`, `macos/Info.plist` (UTI `dev.domcast.dcast`), `macos/QUICKLOOK.md` | `.app` built and verified with `open -a` and `open file.dcast` (after `lsregister`). Quick Look: design + steps only |
| Windows | `windows/domcast.reg`, `windows/domcast-uninstall.reg`, `windows/installer.nsi` | **untested**, written from the docs |
| Linux | `linux/domcast.desktop`, `linux/domcast-mime.xml`, `linux/install.sh` | **untested**, syntax-checked only |
