#!/bin/bash
# For people building from source. Homebrew users: use `brew services start tabgate` instead.
# Builds Tabgate and makes it start automatically when you log in to your Mac.
set -euo pipefail
cd "$(dirname "$0")/.."

echo "Building Tabgate (first build takes a few minutes)..."
cargo build --release

mkdir -p "$HOME/.local/bin"
cp target/release/tabgate "$HOME/.local/bin/tabgate"

PLIST="$HOME/Library/LaunchAgents/com.ariqmbrilian.tabgate.plist"
mkdir -p "$HOME/Library/LaunchAgents" "$HOME/Library/Logs"
cat > "$PLIST" <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.ariqmbrilian.tabgate</string>
  <key>ProgramArguments</key><array><string>$HOME/.local/bin/tabgate</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>$HOME/Library/Logs/tabgate.log</string>
  <key>StandardErrorPath</key><string>$HOME/Library/Logs/tabgate.log</string>
</dict>
</plist>
PL

launchctl bootout "gui/$(id -u)" "$PLIST" 2>/dev/null || true
launchctl bootstrap "gui/$(id -u)" "$PLIST"

echo
echo "Done. Tabgate now runs in the background and starts at login."
echo "Open http://localhost:7272 in Helium, click Request access, then Allow."
echo "Logs: ~/Library/Logs/tabgate.log"
