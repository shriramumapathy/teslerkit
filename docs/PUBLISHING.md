# Publishing

Pushing a tag such as `v0.5.0` tests, builds and releases the package. With a signing key in place,
the release also goes into the apt repository and the website, so users get it as an update.

## One-time setup by the owner

Anyone with the signing key can send updates to every user. Make it on your own computer, and never
paste it into a chat or commit it.

1. Make the key:

   ```bash
   gpg --quick-gen-key "TeslerKit packages" ed25519 sign 5y
   ```

   GitHub cannot type a password, so leave it empty when asked.

2. Save a backup somewhere offline, such as a USB stick. Without it, every user has to reinstall if
   the key is lost.

   ```bash
   gpg --armor --export-secret-keys "TeslerKit packages" > teslerkit-SECRET.asc
   ```

3. On GitHub, open **Settings → Secrets and variables → Actions**, add a secret named
   `APT_SIGNING_KEY`, and paste the contents of that file. Then delete the file from your computer.

4. On GitHub, open **Settings → Pages** and set the source to **GitHub Actions**.

5. Put the public half in the repository. This one is safe to share:

   ```bash
   gpg --armor --export "TeslerKit packages" > packaging/teslerkit.asc
   ```

The next release then carries the key, sets up updates when installed, and is published.
