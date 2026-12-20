# Publishing Tabgate on GitHub + Homebrew

When you're done, anyone can install Tabgate with:

```bash
brew install ariqmbrilian/tap/tabgate
tabgate open
```

That needs **two public GitHub repositories**:

| Repo | What's in it | Folder in the zip |
|---|---|---|
| `ariqmbrilian/tabgate` | The source code. GitHub Actions builds the Mac apps from it. | `tabgate/` |
| `ariqmbrilian/homebrew-tap` | Only the Homebrew formula (`Formula/tabgate.rb`). The name must start with `homebrew-`: Homebrew turns `ariqmbrilian/tap` into `github.com/ariqmbrilian/homebrew-tap`. | `homebrew-tap/` |

## One-time setup

### 1. Create the two repositories

On github.com, click **+ → New repository** twice:
- Name `tabgate`, **Public**. Don't tick "Add a README", .gitignore or license (they're already in the folder).
- Name `homebrew-tap`, **Public**, same: nothing ticked.

If you already created a `trdp` repo earlier, you can rename it instead: **Settings → General → Repository name → `tabgate`**. GitHub redirects the old address.

*With the GitHub CLI instead (`brew install gh`, then `gh auth login`):* step 2's commands can be replaced by `gh repo create ariqmbrilian/tabgate --public --source=. --push`, run inside the `tabgate` folder (and the same with `homebrew-tap` in its folder).

### 2. Upload the code

In Terminal (fish works fine with these):

```bash
cd ~/Downloads/tabgate
git init -b main
git add .
git commit -m "Tabgate 0.3.0"
git remote add origin https://github.com/ariqmbrilian/tabgate.git
git push -u origin main

cd ~/Downloads/homebrew-tap
git init -b main
git add .
git commit -m "Tap for Tabgate"
git remote add origin https://github.com/ariqmbrilian/homebrew-tap.git
git push -u origin main
```

If `git push` asks for a password, GitHub needs a token rather than your account password. The easiest fix is `brew install gh && gh auth login`; after that `git push` just works.

Open the `tabgate` repo → **Actions** tab: the **CI** run builds and tests the code (5–10 minutes the first time). It should finish with a green tick.

### 3. Let releases update Homebrew automatically

The release workflow needs permission to write the formula into `homebrew-tap`:

1. github.com → your avatar → **Settings → Developer settings → Personal access tokens → Fine-grained tokens → Generate new token**.
2. Name: `tabgate tap updater`. Expiration: 1 year is fine (set yourself a reminder).
3. **Repository access → Only select repositories → `ariqmbrilian/homebrew-tap`**.
4. **Permissions → Repository permissions → Contents → Read and write**. Leave everything else unchanged.
5. **Generate token** and copy it.
6. Open the **`tabgate`** repo → **Settings → Secrets and variables → Actions → New repository secret**. Name: `TAP_TOKEN`. Value: the token. **Add secret**.

## Publishing a version

1. The version is in `Cargo.toml` (`version = "0.3.0"`). For a later release, change it, run `cargo build` once (updates `Cargo.lock`), then commit and push.
2. Tag the **same** version and push the tag:

   ```bash
   git tag v0.3.0
   git push origin v0.3.0
   ```

3. Watch **Actions → Release** (about 5–10 minutes). When it's green:
   - the **Releases** page has `tabgate-v0.3.0-aarch64-apple-darwin.tar.gz` (Apple Silicon) and `…-x86_64-apple-darwin.tar.gz` (Intel), each with a checksum,
   - `homebrew-tap` has a new commit adding `Formula/tabgate.rb`.

4. Install it like a user would:

   ```bash
   brew update
   brew install ariqmbrilian/tap/tabgate
   tabgate --version
   tabgate open
   ```

If the tag doesn't match `Cargo.toml`, the release stops with an error instead of publishing a mismatched build.

## Troubleshooting

| Problem | Fix |
|---|---|
| Release shows "TAP_TOKEN secret not set" | Add the secret (step 3), or download `tabgate.rb` from the run's **Artifacts** and put it in `homebrew-tap/Formula/` yourself |
| The tap update fails with 403 | The token can't write to `homebrew-tap`: check its repository access, the Contents permission, and that it hasn't expired |
| `brew install` says "No available formula" | `homebrew-tap` must be public, named exactly that, with the file at `Formula/tabgate.rb`. Run `brew update` and try again |
| `brew install` reports a checksum mismatch | A release file was replaced after the formula was written. Delete that release and its tag on GitHub, then push the tag again |
| CI fails | Open the failed step's log and send it over |

## Code signing

Releases aren't signed with an Apple Developer ID. That's fine for Homebrew: files it installs aren't quarantined, so there's no "unidentified developer" warning. The only side effect: after an upgrade, macOS asks once whether `tabgate` may use the Keychain. Click **Always Allow**.
