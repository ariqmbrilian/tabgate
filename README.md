# Tabgate

**RDP, SSH and VNC in your browser tabs on macOS.** Open your Windows servers, Linux servers and Macs inside Helium (or any Chromium browser), one tab per machine, like tabs in VS Code. Passwords stay in the macOS Keychain, SSH keys stay on your Mac.

[![CI](https://github.com/ariqmbrilian/tabgate/actions/workflows/ci.yml/badge.svg)](https://github.com/ariqmbrilian/tabgate/actions/workflows/ci.yml)

- One browser tab per server, ⌘K quick switcher, groups with “Open all”
- **SSH terminal tabs** too: keys, ssh-agent (1Password, Secretive) or password; import from `~/.ssh/config`
- **VNC tabs**: Linux desktops (TigerVNC, x11vnc…), Raspberry Pi, and Macs with Screen Sharing
- Live status dots (is the server up?), auto-reconnect after Wi-Fi drops or sleep
- Passwords in the macOS Keychain, certificate warnings like the Windows App
- Clipboard sync, ⌘C/⌘V work as Ctrl+C/Ctrl+V, Ctrl+Alt+Del button, full screen
- Background tabs pause screen updates, so 10 open servers stay light

```
Helium tab ──WebSocket──▶ tabgate helper (on your Mac, localhost only) ──RDP/TLS──▶ Windows VM :3389
```

The RDP client ([IronRDP](https://github.com/Devolutions/IronRDP), compiled to WebAssembly) runs inside the tab. Browsers can't open a direct connection to port 3389, so the small `tabgate` helper on your Mac relays the traffic, much like Azure Bastion does in the cloud.

---

## Install

```bash
brew install ariqmbrilian/tap/tabgate
tabgate open
```

`tabgate open` starts the Tabgate helper in the background if it isn't running yet, then opens it in Helium. The first time, click **Request access**, then **Allow** in the macOS dialog.

| Task | Command |
|---|---|
| Open Tabgate (starts it if needed) | `tabgate open` |
| Is it running? | `tabgate status` |
| Stop it | `tabgate stop` |
| Start it automatically at every login | `brew services start tabgate` (undo: `brew services stop tabgate`) |
| Update | `brew upgrade tabgate && tabgate stop && tabgate open` |
| Logs | `tail -f $(brew --prefix)/var/log/tabgate.log` |
| Uninstall | `tabgate stop && brew uninstall tabgate` |

Requires macOS 12 or later (Apple Silicon or Intel) and a Chromium-based browser: Helium, Chrome, Brave, Arc, Edge.

<details>
<summary>Build from source instead</summary>

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh   # Rust, if needed
git clone https://github.com/ariqmbrilian/tabgate && cd tabgate
cargo run --release -- --open
```

To run it in the background at login without Homebrew: `./scripts/install-autostart.sh` (remove with `./scripts/uninstall-autostart.sh`).
</details>

<details>
<summary>Upgrading from TabRDP / trdp</summary>

Tabgate was called TabRDP (command `trdp`). Stop and remove the old one first: `trdp stop`, then `brew uninstall trdp` or `cargo uninstall trdp`. The first time Tabgate starts, it moves your saved connections, paired browsers and trusted certificates and host keys over, and it moves Keychain passwords the first time each connection is used. Nothing needs re-entering.
</details>

## Use it

1. Open **http://localhost:7272** in Helium.
2. Click **New connection** and enter the name, host/IP, username, password and group (for example *Production*). Leave **Save password in Keychain** ticked.
3. Click **Save & open**. The server opens in a new tab named after it.
4. Next time, just click the connection on the left. If its tab is already open, Helium jumps to that tab.

| To… | Do this |
|---|---|
| Find and open a server fast | Press **⌘K** (or `/`), type a few letters (e.g. `sp1` finds *sql-prod-01*), press **Enter**. **⌘Enter** edits it instead |
| See which servers are up | Dot next to each server: **green** = answers on its RDP port, **red** = doesn't (VM off, wrong network/VPN), **grey** = checking. Hover for the response time. Refreshes every 20 s |
| See which servers are open | **OPEN** badge next to servers that have a tab |
| Copy a server's settings | Edit it → **Duplicate**. Everything is copied, including the Keychain password; change the name and host, then **Save** |
| Jump back to the server list from a session | The grid icon at the far left of the tab's top bar |
| Open every server in a group | Click **Open all** next to the group name |
| Edit / delete a connection | Hover it and click the pencil icon |
| Send Ctrl+Alt+Del or the Windows key | Buttons in the tab's top bar |
| Copy / paste | Use **⌘C / ⌘V** as normal. In the remote session ⌘ acts as Ctrl |
| Full screen | The ⛶ button. In full screen more shortcuts (like ⌘Tab) go to Windows |
| Change the size | Resolution **Fit to tab** follows the window size; or pick a fixed size |

### Auto-reconnect

If the connection drops (Wi-Fi blip, Mac wakes from sleep, VPN reconnects, helper restarted), the tab reconnects by itself: after 2, 4, 8, 15, then every 30 seconds, for about 10 minutes. It retries at once when the network comes back or you switch to the tab. Click **Reconnect now** or **Stop** at any time.

It does **not** reconnect when the session was ended on purpose: you clicked Disconnect, signed out or chose Disconnect inside Windows, an admin disconnected you, or Windows' idle timeout ended it. It also stops on a wrong password or a certificate warning. Turn it off per server in the editor (**Reconnect automatically…**).

### First-time prompts

- **Allow this browser (once per browser):** click **Request access**, then **Allow** in the macOS dialog. If that dialog ever appears when you didn't click anything, click **Deny**: some other program is asking for your passwords.
- **First connection to each server:** Tabgate shows the server's certificate fingerprint and asks you to trust it. After that it connects without asking, unless the certificate changes (see Security).
- **macOS Keychain:** "tabgate wants to use your confidential information…" → click **Always Allow**.
- **Helium clipboard:** "localhost wants to see text and images copied to the clipboard" → **Allow** (needed for clipboard sync).
- **Pop-ups:** when you use **Open all**, Helium may block extra tabs. Click the blocked-pop-up icon in the address bar → **Always allow pop-ups from localhost**.

## Good to know

- **Resource use:** the helper uses a few MB of RAM. Each tab uses roughly 30–80 MB. Tabs you are not looking at ask the server to stop sending screen updates, so background tabs use almost no CPU or network.
- **Where things are stored:**
  - Connections (no passwords): `~/Library/Application Support/Tabgate/connections.json`
  - Passwords: Keychain Access app → search **Tabgate**
- **Security:**
  - The helper only listens on `127.0.0.1`, and requests from other websites are refused.
  - **Paired browsers only:** nothing (pages, passwords, connections) works without a cookie. Helium gets it once, after you approve it in a Mac dialog or start with `--open`. The cookie is HttpOnly, so web pages and other programs can't read it. To forget all paired browsers: `tabgate reset-pairing`, then `tabgate stop && tabgate open`.
  - **Certificates:** you trust each server's certificate once. If it later changes, Tabgate stops **before sending your password** and shows the old and new fingerprints. A renewed certificate is normal; if you're not expecting a change, click **Don't connect**.
  - **Saved servers only:** the helper refuses to connect anywhere that isn't on your connections list.
  - Servers that only offer old RDP security without TLS are refused.
- **Trusted certificates file:** `~/Library/Application Support/Tabgate/known_hosts.json` (delete a line to be asked again).
- **Port in use?** Another copy is probably running already (`tabgate status`). To use another port, set `TABGATE_PORT`.
- **After an upgrade** macOS may ask again whether `tabgate` can use your Keychain: click **Always Allow**. This happens because the app isn't signed with an Apple Developer ID.

## SSH

Pick **SSH · Terminal** when you create a connection, or click **Import SSH servers** to add the `Host` entries from your `~/.ssh/config` (wildcard entries like `Host *` are skipped). SSH servers open as terminal tabs: colors, `vim`, `htop`, `tmux`, copy/paste (⌘C/⌘V) and resizing all work. **A− / A+** change the text size.

**Signing in.** *Automatic* (the default) tries, in order:
1. your **ssh-agent** (macOS's own, or 1Password / Secretive if `SSH_AUTH_SOCK` points to them),
2. your key files: the one set on the connection, or `~/.ssh/id_ed25519`, `id_ecdsa`, `id_rsa`,
3. the password saved in Keychain,
4. keys with a passphrase (it asks for the passphrase; it's never saved),
5. asking you for the password (tick **Save password in Keychain** to skip this next time).

Choose *Key file only* or *Password only* on the connection to skip the others. The helper on your Mac does the signing in, so your keys and passwords never reach the browser page.

**Host keys.** The first connection shows the server's fingerprint (`SHA256:…`) and asks you to trust it. Servers you already trust in Terminal (`~/.ssh/known_hosts`) connect straight away. If a host key changes, the tab stops before sending anything and warns you. Trusted keys are kept in `~/Library/Application Support/Tabgate/ssh_known_hosts.json`.

**Ending a session.** Typing `exit` ends it normally (no auto-reconnect). A dropped connection (Wi-Fi, sleep, server reboot) reconnects by itself, like RDP tabs. A reconnect starts a new shell; use `tmux` or `screen` on the server if you want to keep programs running across drops.

Not supported yet: jump hosts (`ProxyJump`), port forwarding, file transfer (SFTP), and `~/.ssh/config` options other than HostName, User, Port and IdentityFile.

## VNC

Pick **VNC · Screen sharing** when you create a connection (port 5900 by default). It works with:
- Linux desktops: TigerVNC, TightVNC, x11vnc, RealVNC
- Raspberry Pi
- **Macs with Screen Sharing on**: fill in your Mac account's username and password

The VNC tab has Ctrl+Alt+Del, **View only** (watch without controlling), Fit / Real size, full screen and clipboard sync. Other people already looking at the same screen stay connected when you join. Auto-reconnect works as it does for RDP and SSH.

**Security:** plain VNC isn't encrypted. Only Apple's Screen Sharing sign-in and RealVNC's RSA-AES mode protect the password. Use VNC inside your VPN or Zero Trust network, not across the open internet. Tabgate only connects to VNC servers you saved.

On a VNC tab, ⌘ is sent as the ⌘/Super key (right for Macs). On a Linux desktop, use Ctrl for shortcuts.

## Domain accounts (e.g. CORP\Administrator)

Domain accounts sign in with NLA, using NTLM. Any of these work:

| Username | Domain field |
|---|---|
| `CORP\Administrator` | empty or `CORP` |
| `Administrator` | `CORP` |
| `administrator@corp.local` | empty |

`Administrator` with no domain signs in to the server's **local** Administrator account, not the domain one.

A domain account can still be refused by domain policy. Tabgate doesn't do Kerberos yet, so these block it:
- the account is in the **Protected Users** group (common hardening for Domain Admins: it forbids NTLM),
- a GPO restricts or denies NTLM (*Network security: Restrict NTLM*),
- the account must change its password at next sign-in, or requires a smart card.

The Windows App works in those cases because it can use Kerberos. Ask your admin, or use a non-protected admin account for RDP.

## Troubleshooting

| Message in the tab | What to check |
|---|---|
| Server unreachable | Is the VM on? Right IP/port? Are you on the right network/VPN? |
| Wrong username or password | Retype it in the sign-in box. For a domain account use `CORP\Administrator`, `administrator@corp.local`, or fill Domain: `Administrator` alone means the server's *local* Administrator. Also see "Domain accounts" below |
| Security negotiation failed | The server requires a mode Tabgate can't use. Make sure Remote Desktop is enabled; NLA on or off both work |
| Could not reach the Tabgate helper | The helper stopped. Run `tabgate open` and check `$(brew --prefix)/var/log/tabgate.log` |
| The server's certificate has changed | Expected after renewing a certificate or rebuilding the VM. Otherwise don't connect, and check with whoever runs the server |
| Legacy security only | On the server, set Remote Desktop to use TLS (Negotiate or SSL security layer) |

The helper writes one line per connection to its log (`$(brew --prefix)/var/log/tabgate.log`), which helps when something fails.

## What's inside

```
src/main.rs      web server, API, security checks
src/auth.rs      browser pairing (cookie + Mac approval dialog)
src/certs.rs     trusted server certificates
src/status.rs    reachability checks for the status dots
src/ssh.rs       SSH sessions, sign-in, host keys, ~/.ssh/config import
src/vnc.rs       VNC relay (noVNC runs in the tab)
src/proxy.rs     RDCleanPath WebSocket ⇄ RDP relay (TCP + TLS)
src/store.rs     saved connections (JSON)
src/secrets.rs   macOS Keychain
web/             the pages you see in Helium
web/vendor/      IronRDP web client (MIT/Apache-2.0), xterm.js (MIT), noVNC (MPL-2.0). See web/vendor/THIRD-PARTY.md
```


## Releasing (maintainers)

See [PUBLISHING.md](PUBLISHING.md). In short: bump `version` in `Cargo.toml`, then `git tag vX.Y.Z && git push origin vX.Y.Z`. GitHub Actions builds both Mac binaries, creates the release and updates the Homebrew tap.

## License

MIT. Includes the IronRDP web client by Devolutions (MIT / Apache-2.0), xterm.js (MIT) and noVNC (MPL-2.0, unmodified). Details and source links: `web/vendor/THIRD-PARTY.md`.
