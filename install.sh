#!/bin/sh
# Builds diskclean, installs the command to ~/.local/bin and the desktop app to ~/Applications.
set -e
cd "$(dirname "$0")"

# Copy to a new file and rename over the old one. Writing into a binary that
# is running (the menu bar item, the recorder) makes macOS kill the next start.
put() {
  cp "$1" "$2.new"
  mv -f "$2.new" "$2"
}
# The command: terminal only (about 1 MB). The background recorder runs this one.
cargo build --release --no-default-features --target-dir target/cli
mkdir -p "$HOME/.local/bin"
put target/cli/release/diskclean "$HOME/.local/bin/diskclean"
# The app: everything plus the desktop window and menu bar item.
cargo build --release

app="$HOME/Applications/diskclean.app"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
put target/release/diskclean "$app/Contents/MacOS/diskclean"

# Icon: assets/icon.png (from assets/make_icon.py) at every size macOS wants.
set_dir=$(mktemp -d)/AppIcon.iconset
mkdir -p "$set_dir"
for n in 16 32 128 256 512; do
  sips -z $n $n assets/icon.png --out "$set_dir/icon_${n}x${n}.png" >/dev/null
  sips -z $((n * 2)) $((n * 2)) assets/icon.png --out "$set_dir/icon_${n}x${n}@2x.png" >/dev/null
done
iconutil -c icns "$set_dir" -o "$app/Contents/Resources/AppIcon.icns"
rm -rf "$(dirname "$set_dir")"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>diskclean</string>
  <key>CFBundleDisplayName</key><string>diskclean</string>
  <key>CFBundleIdentifier</key><string>local.diskclean</string>
  <key>CFBundleExecutable</key><string>diskclean</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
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
# Make Finder and the Dock pick up a changed icon.
touch "$app"
echo "Installed: diskclean (command) and $app"

# Restart the menu bar item so it runs the new build.
BAR="$HOME/Library/LaunchAgents/local.diskclean.bar.plist"
if [ -f "$BAR" ]; then
  launchctl bootout "gui/$(id -u)/local.diskclean.bar" 2>/dev/null || true
  launchctl bootstrap "gui/$(id -u)" "$BAR" && echo "Restarted the menu bar item."
fi
