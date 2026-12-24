#!/bin/sh
# Signs diskclean-lab so other programs of the same user may read its memory.
# While developing: sh assets/sign_lab.sh target/release/diskclean-lab
set -e
rights=$(mktemp)
cat > "$rights" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>com.apple.security.get-task-allow</key><true/></dict></plist>
PLIST
codesign --force --sign - --entitlements "$rights" "$1" 2>/dev/null
rm "$rights"
