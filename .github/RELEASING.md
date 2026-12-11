# Releasing Witness

Pushing a version tag starts [`release.yml`](workflows/release.yml), which:

1. Checks that the tag matches the version in every file and that the signing key secret exists, then creates a **draft** GitHub release.
2. Runs the full CI suite.
3. Builds macOS (Apple Silicon and Intel, as `.dmg` and `.app.tar.gz`), Windows (NSIS installer) and Linux (AppImage) with the official [`tauri-action`](https://github.com/tauri-apps/tauri-action). The action signs the update files, uploads everything to the draft and writes `latest.json`, the update manifest.
4. Verifies the draft as an installed copy will see it: `latest.json` lists every platform, and every file it points to matches the public key built into the app.

Users get nothing until you publish the draft.

## How installed copies find updates

```
Witness  ──GET──▶  meridiansecuritylabs.com/witness/latest.json
                       │  redirect (Vercel)
                       ▼
                   github.com/meridiansec/Witness/releases/latest/download/latest.json
                       │  points at the signed update files of that release
                       ▼
                   download → verify signature with the built-in public key → install → relaunch
```

The updater always uses the `.app.tar.gz` on macOS, whether Witness was first installed from the DMG or the `.app.tar.gz`.

GitHub's `releases/latest` is the newest **published** release that is not marked as a pre-release. Drafts are invisible to it, which is why publishing is the release switch. **Never tick "Set as a pre-release"**, or installed copies will not see that release.

## Cutting a release

```sh
git checkout main && git pull
npm run release -- 1.2.3          # sets the version in all files, commits, tags v1.2.3
git push origin main --follow-tags
```

Then:

1. Watch the **Release** workflow in the Actions tab. Wait for the **Verify** job; its summary links to the draft.
2. Download the draft's files and install them on whatever platforms you can. Check that a copy of the previous version updates to the new one (Settings → Updates → Check for Updates).
3. Edit the release notes if you want, then click **Publish release**.

If a build fails, fix it on `main`, delete the draft and the tag (`git push origin :v1.2.3 && git tag -d v1.2.3`), and release again. Re-running failed jobs on the same tag also works, because the workflow reuses an existing draft.

### Rolling back

The updater only moves forward, so a published release cannot be pulled back from users who already installed it. Release a fixed patch version (for example 1.2.4). To stop more users from getting a bad release in the meantime, delete that release (or turn it back into a draft); `releases/latest` then points at the previous one again.

## One-time setup

### 1. Updater signing key

Updates are signed with a key pair. The public key is built into the app (`plugins.updater.pubkey` in `src-tauri/tauri.conf.json`), and the private key lives only in GitHub secrets and your backup.

```sh
npm run tauri signer generate -- -w ~/.tauri/witness-updater.key
```

Choose a strong password when asked. This creates `~/.tauri/witness-updater.key` (private) and `~/.tauri/witness-updater.key.pub` (public).

- Put the contents of the `.pub` file into `plugins.updater.pubkey` and commit it.
- Store the repository secrets:

  ```sh
  gh secret set TAURI_SIGNING_PRIVATE_KEY < ~/.tauri/witness-updater.key
  gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD     # paste the password when prompted
  ```

- Back up the `.key` file and its password in a password manager.

> [!CAUTION]
> If the private key or its password is lost, every installed copy of Witness can never update automatically again; users would have to reinstall by hand. Never commit the private key.

If the secret ever stops matching the committed public key, the **Verify** job fails before anyone can publish an update that installed copies would reject.

### 2. Update check redirect on meridiansecuritylabs.com (Vercel)

Add to the website's `vercel.json` (merge into an existing `redirects` array if there is one), and delete any static `witness/latest.json` file the site still serves:

```json
{
  "redirects": [
    {
      "source": "/witness/latest.json",
      "destination": "https://github.com/meridiansec/Witness/releases/latest/download/latest.json",
      "permanent": false
    }
  ]
}
```

Keep it temporary (`"permanent": false`) so nothing caches it forever. Keeping your own domain in the app means release hosting can move later without shipping a new app.

The one-command installers (`/witness/install.sh` and `/witness/install.ps1`) live in the website's repository, not here. They read `latest.json` from GitHub to pick the release, so they never need updating for a new version.

### 3. Website download links

Release file names include the version (for example `Witness_1.2.3_aarch64.dmg`), so the website reads the current files from `https://api.github.com/repos/meridiansec/Witness/releases/latest` and links each asset's `browser_download_url`.

## Files

| File | Purpose |
| --- | --- |
| `.github/workflows/release.yml` | The release pipeline |
| `scripts/release/bump-version.mjs` | `npm run release`: set the version, commit, tag |
| `scripts/release/check-version.mjs` | `npm run check:versions`: every file agrees (and matches the tag in CI) |
| `scripts/release/versions.mjs` | Reads and writes the version in each file, for the two scripts above |
| `scripts/release/verify-updater-signature.mjs` | Checks an update file against the public key built into the app |
## Code signing

Witness is not signed with an Apple Developer ID or a Windows code-signing certificate, so first launches show a Gatekeeper or SmartScreen warning (the README explains how to get past it). macOS builds are ad-hoc signed (`bundle.macOS.signingIdentity: "-"`), which avoids the "app is damaged" error on Apple Silicon. Updates installed by the app are not affected by either warning. Adding real certificates later only needs extra secrets passed to the build step.
