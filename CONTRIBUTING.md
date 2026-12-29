# Contributing to Solinear

Bug reports, fixes and new features are welcome. Solinear is run by one person in their spare time, so small and clear beats big and complete.

## Report a bug

[Open an issue](https://github.com/v7ren/solinear/issues/new) with:

- what you did, what you expected and what happened
- the Solinear version and the system on **both** devices (the one you watch on and the one you control)
- a screenshot or log, if you have one. Remove names, email addresses, IP addresses and keys first: issues are public.

**Found a security problem?** Don't describe it in public. Open an issue that only says you found one, and we'll agree on a private way to send the details.

## Before you write code

- **Small fix:** just send it.
- **New feature or a big change:** open an issue first. It saves you from building something that doesn't fit or is already being worked on.

A change is easier to accept when it:

- does one thing. Three features are three pull requests.
- keeps people in charge of their own computer. Anything that shows the screen, reads files or controls the computer is off by default or asks first, and guests never get it by accident. The one exception is the live picture on your own devices' cards: it's on by default, with a switch to turn it off.
- needs no server of ours. Solinear has none.

## Send a pull request

1. Fork the repository and start your branch from **`rust-rewrite`**, not `main`. That is where work happens; `main` is what was last released.
2. Make the change, with a test for new logic.
3. Run the checks (below).
4. Open the pull request against `rust-rewrite`. Say what changed, why, and what you tried by hand and on which systems. "Not tried on a Mac" is a fine thing to write.

Good to know:

- Match the code around yours, and don't reformat files: the Rust code is not run through `rustfmt`.
- Don't change a check to make it pass. If a check is wrong, say so in the pull request.
- If you change a call between devices, update [`app/CONTRACT.md`](app/CONTRACT.md) in the same pull request.
- Text people see is in English and Traditional Chinese (`app/ui/i18n.js`). If you can't write the Chinese, say so and we'll add it.
- Never commit keys, logins, logs, or the names and addresses of your devices.
- AI tools are fine. You are still the one who has read, understood and tried what you send. [`AGENTS.md`](https://github.com/v7ren/solinear/blob/rust-rewrite/AGENTS.md) has the rules for AI agents.

## Run the checks

You need Rust (stable, with `clippy`), the Go version in [`app/helper/go.mod`](app/helper/go.mod), Node 22 and Python 3.12. The same checks run on Windows for every pull request.

Commit your change, then in the repository's folder:

```powershell
git remote add upstream https://github.com/v7ren/solinear.git
git fetch upstream
$env:CI = "true"
python -I .agents/pipeline/gate.py fast --base upstream/rust-rewrite
```

`CI` makes the script build in the normal folders instead of the maintainer's build drive.

To look at the interface without building anything, open `app/ui/index.html?signedin` in a browser: it runs with made-up devices.

The README has [the steps for a full build](README.md#build-from-source). The Windows installer also needs the patched Apollo and Moonlight, which you build separately; you don't need them for the checks.

## License

Solinear is [GPL-3.0](LICENSE). By sending a change you agree to share it under the same license, and you keep the copyright to your work. If you include code from somewhere else, name the project and its license in the pull request.
