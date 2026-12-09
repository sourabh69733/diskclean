#!/bin/sh
# Builds diskclean, installs the command to ~/.local/bin and the desktop app to ~/Applications.
set -e
cd "$(dirname "$0")"
cargo build --release
mkdir -p "$HOME/.local/bin"
cp target/release/diskclean "$HOME/.local/bin/diskclean"

app="$HOME/Applications/diskclean.app"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
mkdir -p "$app/Contents/MacOS"
cp target/release/diskclean "$app/Contents/MacOS/diskclean"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>diskclean</string>
  <key>CFBundleDisplayName</key><string>diskclean</string>
  <key>CFBundleIdentifier</key><string>local.diskclean</string>
  <key>CFBundleExecutable</key><string>diskclean</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
# Ad-hoc signature so macOS runs the copied binary.
codesign --force --sign - "$app" >/dev/null 2>&1 || true
echo "Installed: diskclean (command) and $app"

# Restart the menu bar item so it runs the new build.
BAR="$HOME/Library/LaunchAgents/local.diskclean.bar.plist"
if [ -f "$BAR" ]; then
  launchctl bootout "gui/$(id -u)/local.diskclean.bar" 2>/dev/null || true
  launchctl bootstrap "gui/$(id -u)" "$BAR" && echo "Restarted the menu bar item."
fi
