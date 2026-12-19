# Solinear's patches to Apollo

On top of Apollo `v0.4.6` (github.com/ClassicOldSong/Apollo).

| Patch | What it does |
|---|---|
| 0001 | `POST /api/input-remap` changes the key map while running (no restart, a stream keeps going); new `keycombos` config: `[held, pressed, replacement]` triples, e.g. Mac Cmd+Tab -> Alt+Tab |
| 0002 | `--creds` keeps the state file's numbers and booleans (it used to turn them into strings, then fail reading its state) |
| 0003 | The Windows service passes its arguments on to `Sunshine.exe`, so a service under another name can use its own config |
| 0004 | Fix-up for 0001: `keycombos` last in `input_t` (the config is initialized by position) |
| 0005 | Builds with current MSYS2: OpenSSL 3.6 accessors, MinGW's own synthetic pointer declarations |
| 0007 | `system_tray = false` hides Apollo's own tray icon (Solinear has its own). `SUNSHINE_ENABLE_TRAY=OFF` doesn't link on Windows, hence a runtime setting |
| 0008 | The service writes its own `solinear-sunshine.log` when started with arguments, so it can run next to an installed Sunshine/Apollo service (they share `sunshine.log` otherwise and the second one stops) |
| 0006 | Host shortcuts (Ctrl+Alt+Shift+F<n> etc.) are detected on the keys the client pressed, not their remap, so they work for a Mac client whose Ctrl is remapped |
| 0009 | Pairing no longer crashes the host: on success `clientpairingsecret` erased the pairing session and then erased it again through the dead entry (a use after erase; an access violation in `std::_Hash_bytes` in about a quarter of the pairings, whenever the save of the state file in between got the freed memory). The session is now erased once, at the end. Upstream master still has it |
| 0010 | Same kind of bug in `pin()`: when `getservercert` fails (a PIN posted again for a session still waiting, e.g. after a wrong PIN; a short salt) it erases the session, and `pin()` went on to use it. It now takes the waiting response and sets the name before the call |
| 0011 | A quit ends only what the asking client owns, never another device's session. `/cancel` and the "terminate" app ended every stream and the running app, whoever asked. The running app now has an owner, the paired client that attached to it last (launch or resume; a web UI launch is nobody's). A client that owns the app or has a stream, with no other client streaming or attaching, ends everything as before; with others streaming, only its own streams end; a client that owns nothing ends nothing and gets status 599 with `cancel` 0. The web UI's close and the host's own shutdown paths are unchanged. Checked live with two and three clients (17 steps). Old hosts keep the old behaviour; Solinear's clients also check before they send a quit. |

Build (MSYS2 UCRT64, packages from Apollo's `docs/building.md`):

```bash
git clone --depth 1 --branch v0.4.6 --recurse-submodules --shallow-submodules https://github.com/ClassicOldSong/Apollo.git apollo-src
cd apollo-src && git am ../solinear/apollo-patches/*.patch
cmake -B build -G Ninja -S . -DBUILD_DOCS=OFF -DBUILD_TESTS=OFF -DCMAKE_BUILD_TYPE=Release
# CMake 4 rejects Boost 1.88's locale source_group: in build/_deps/boost-src/libs/locale/CMakeLists.txt add
#   list(FILTER sources_inc INCLUDE REGEX "^include/boost/locale/")
# after the line `list(FILTER sources_inc EXCLUDE REGEX "^src/")`, then run cmake again
ninja -C build
```

Without downloads, from an existing checkout that has built once (2 min 20 s on 16 threads): copy the tree without `build/`, copy `build/_deps/boost-src` (it has the CMake 4 fix) next to it, and configure with `-DNPM_OFFLINE=ON -DFETCHCONTENT_SOURCE_DIR_BOOST=<that copy>`. In a shell started from Git Bash, `export PROCESSOR_ARCHITECTURE=AMD64` first: CMake names the FFmpeg prebuilt folder (`third-party/build-deps/dist/Windows-AMD64`) after it.

Outputs `build/sunshine.exe` and `build/tools/sunshinesvc.exe` (static apart from Windows DLLs).
