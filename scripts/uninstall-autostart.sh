#!/bin/bash
# Stops Tabgate and removes it from login items. Saved connections and Keychain passwords are kept.
set -u
PLIST="$HOME/Library/LaunchAgents/com.ariqmbrilian.tabgate.plist"
launchctl bootout "gui/$(id -u)" "$PLIST" 2>/dev/null || true
rm -f "$PLIST" "$HOME/.local/bin/tabgate"
echo "Tabgate stopped and removed from login. Your saved connections are still in"
echo "~/Library/Application Support/Tabgate/ and passwords in Keychain (search 'Tabgate')."
