# solclient for Android (experimental)

Run `powershell -File client\android\build.ps1`. It builds the Rust library for arm64-v8a and x86_64, then the app, offline, and writes
`E:\solinear-build\solclient-android\solclient-experimental.apk` (application id `com.solinear.client.solclient`, debug key only).
If a Rust target is missing it prints the `rustup target add` line and stops.
