# Flathub: on hold

Checked against [Flathub's requirements](https://docs.flathub.org/docs/for-app-authors/requirements)
in December 2026. Read them again before starting, because they change.

## Rules that decide how this is done

- **The manifest must be written by a person.** It "must not contain AI-generated or AI-assisted
  content". AI tools must not open the submission, or write its commit messages, description or
  replies. Breaking these rules can lead to a ban. So AI tools must not draft a manifest here either.
- **AI-written code must be disclosed**, with the parts and the rough extent. That is most of
  TeslerKit. Reviewers may accept or refuse it.
- **New projects are generally refused.** They want tagged releases, real use and some history.
- **Apps that depend on the host or on one desktop are generally refused**, and so are desktop
  extensions. On GNOME, TeslerKit needs its extension, which would have to be installed separately.
- The ID needs a domain that the owner controls, or `io.github.shriramumapathy.teslerkit`.

## Technical questions, not tested

- Some desktops hide the clipboard protocol from sandboxed apps. History would not work there.
- The sandbox limits starting at login, the KWin script, and the Sway and Hyprland sockets.
- FFmpeg, libvips, LibreOffice, Pandoc and Ghostscript on the computer cannot be used from inside.

## When to look again

After version 1.0, with several releases and real users, and if a person wants to write and maintain
the manifest.
