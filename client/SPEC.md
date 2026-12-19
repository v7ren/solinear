# Game-stream protocol: our own specification

This is the protocol that Moonlight-family clients speak to Apollo and Sunshine hosts, written in our own words for
an independent client. It holds facts, layouts and sequences only, with no code. Byte orders are given per field.
"BE" means big-endian and "LE" means little-endian.

**What this describes.** The host side is Apollo v0.4.6 (commit 3dd307c). The client-side behaviour comes from
moonlight-common-c at commit 874ac95. We had no stock Sunshine source, so anything marked "Sunshine: unverified" is
expected to match but has not been checked.

**How it was made.** It was read from those sources to learn facts. The per-fact source references used to review
it are kept outside the repository. Nothing here is copied code.

**Review status.** An independent review checked pairing, every encryption IV/nonce, the video and audio packet and
FEC layouts, port offsets, control type codes and the input header against both sources. It did not check the
server-info, codec and permission bit tables, the ENet timeouts, the field offsets inside each input packet, or the
ANNOUNCE bitrate arithmetic. Re-check those in the slice that first uses them.

## Overview: one session, start to finish

1. **Find the host** at an address with a base port, 47989 by default. Every other port is an offset from the base
   port.
2. **Server info.** Plain HTTP returns the state, versions, codec support and the HTTPS port.
3. **Pair once** by PIN over plain HTTP, then confirm over HTTPS. The client keeps the host's certificate, and the
   host keeps the client's.
4. **App list, launch or resume** over HTTPS with the client certificate. Launch carries the stream's AES key and
   key id, and returns the RTSP URL.
5. **RTSP** over TCP: OPTIONS, DESCRIBE, SETUP for audio, video and control, ANNOUNCE (the stream parameters), then
   PLAY.
6. **Control channel** over ENet/UDP. The client starts the stream, sends input and periodic pings, and asks for
   IDR frames or reference-frame invalidation. The host sends rumble, HDR info and termination.
7. **Video and audio** over UDP. The client pings each port with the payload it got from RTSP. The host then sends
   RTP packets protected by Reed-Solomon FEC and, when negotiated, AES encryption.
8. **Quit** over HTTPS, or simply disconnect.

## HTTP control plane: addressing, server info, pairing, app list, launch/quit

All requests are HTTP GET (the clipboard push is the only POST). All bodies are XML. Query values are URL-encoded text. Binary values (keys, certificates, challenges) travel as hex text.

### 1. Ports

The host has one configurable base port; the default is 47989. Every other port is a fixed offset from it. The configuration validator accepts bases from 1019 to 65514.

| Purpose | Offset | Default | Transport | Notes |
|---|---|---|---|---|
| HTTP (pairing, public server info) | 0 | 47989 | TCP | No TLS. Also the port advertised by mDNS and reported as "ExternalPort". |
| HTTPS (everything else) | -5 | 47984 | TCP | TLS with mandatory client certificate. Reported in the server info as "HttpsPort". |
| Video | +9 | 47998 | UDP | Announced to the client during RTSP setup, not in HTTP. |
| Control | +10 | 47999 | UDP (ENet) | Announced during RTSP setup. |
| Audio | +11 | 48000 | UDP | Announced during RTSP setup. |
| RTSP | +21 | 48010 | TCP | Announced in the launch/resume response. |

Client rules:
1. Do not hard-code the HTTPS port. Read "HttpsPort" from the server info (fall back to 47984 if absent or unparsable).
2. Do not hard-code the RTSP port. Take it from the digits after the last colon of the session URL returned by launch/resume (fall back to 48010 if the URL is missing or the number is outside 1..65535).
3. Video, control and audio ports come from the RTSP setup replies (another section). The offsets above are the host's defaults and are useful for diagnostics.
4. The reference client's timeouts: 3 s connect for background polling, 5 s connect when the host is believed online, 7 s read. Launch, resume, cancel and the first pairing request use no read timeout (they may block for a long time; the first pairing request blocks until a human enters the PIN).

### 2. Discovery and addressing

1. The host advertises itself over mDNS/DNS-SD as service type `_nvstream._tcp`, port = the HTTP port. The instance name is the host name, truncated to 63 characters, spaces turned into dashes, cut at the first character that is neither alphanumeric nor a dash; "Apollo" if nothing is left.
2. A client can also be given a bare address (IPv4, IPv6 or name) plus an optional HTTP port. Brackets around IPv6 are stripped. An IPv4-mapped IPv6 address should be normalised to plain IPv4 before use with HTTP libraries.
3. A client keeps per host: the unique id from the server info (identity of the machine), the name, the HTTPS port, the MAC, the local address, the pinned server certificate and the last pair state.
4. The host reports the address it saw on the connection as "LocalIP". For connections arriving over IPv6 it reports 127.0.0.1 on purpose; clients must ignore a loopback value there and keep the IPv6 address they connected to. "ExternalIP" is not emitted by this host; "ExternalPort" is.
5. The host listens on IPv4 only or on both families, depending on its address-family setting.

### 3. Common request conventions

1. Every request carries two query parameters: the client identifier (name "uniqueid") and a fresh random UUID (name "uuid"). The reference client sends the fixed 16-character string 0123456789ABCDEF as identifier on all requests, deliberately shared by all Moonlight clients so one client can quit a game started by another. The host ignores the random UUID (a cache-buster).
2. The host uses the identifier only to key an in-progress pairing and to decide "PairStatus" over HTTPS. Authorisation on the HTTPS port is by client certificate, not by identifier.
3. Every response is an XML document with root element "root" carrying an attribute "status_code" and, on errors, "status_message". Almost all errors, including permission failures, are delivered as HTTP 200 with a non-200 "status_code" in the XML. A client must check the attribute on every response. Parse it as a 64-bit number and truncate to 32 bits (some servers send 4294967295, meaning -1).
4. Genuine HTTP errors: an unknown path gives HTTP 404 (body is XML with status_code 404). The app-asset request answers with real HTTP 401 on permission failure and 500 on internal failure.
5. Status codes seen: 200 ok; 400 bad or missing parameter, out-of-order pairing, an app already running; 401 certificate not authorised; 403 permission denied, pairing disabled, or mandatory encryption not supported by the client; 404 unknown app, route or pairing request; 410 the special "terminate" pseudo-app was launched; 503 pairing OTP not available, encoder or capture failed, or nothing to resume. One legacy convention from NVIDIA's own server: status -1 with message "Invalid" means a missing audio capture device; the reference client rewrites it to 418.

### 4. HTTP versus HTTPS

| Endpoint | HTTP (47989) | HTTPS (47984, client certificate required) |
|---|---|---|
| server info | yes, reduced content | yes, full content |
| pairing phases | yes (all four) | only the final "pairchallenge" confirmation (and the host accepts the others too) |
| app list, app asset, launch, resume, cancel, clipboard | not served (404) | yes |
| unpair | not served by this host (404) | not served |

TLS rules:
1. The host presents its own self-signed certificate (RSA 2048, SHA-256, subject "Sunshine Gamestream Host", 20-year validity, generated on first run and stored with its key). TLS 1.0 and 1.1 are disabled.
2. The host requests a client certificate and accepts the TLS handshake with any certificate, then compares the presented certificate to the list of paired client certificates (each stored certificate is trusted as its own root, partial chains allowed, expiry and not-yet-valid ignored, so a client with a wrong clock still works). If nothing matches, the host answers the request (HTTP 200) with status_code 401, message "The client is not authorized. Certificate verification failed.", plus a "query" attribute holding the path.
3. The client must therefore (a) present its pairing certificate on every HTTPS connection, and (b) not rely on a CA chain for the host: trust only the exact certificate pinned at pairing time (compare whole certificates, ignore the host name). Before pairing nothing is pinned, so use HTTP.
4. Reference client strategy for server info: if a server certificate is pinned, try HTTPS first; on a certificate mismatch or a 401, retry over HTTP (so that re-pairing is possible). With no pinned certificate use HTTP.
5. The host closes the connection after each response; connection pooling is pointless.

### 5. Server info request

Request: GET /serverinfo on either port with the two common parameters.

| Element | Type | Meaning / client use |
|---|---|---|
| hostname | text | Display name (host setting, default the machine name). Client falls back to "UNKNOWN" if empty. |
| appversion | four integers joined by dots | Protocol version, "7.1.431.-1". The first number is the generation. The negative last number marks the server as not NVIDIA's. Parse four integers; the last may be negative. Mandatory. |
| GfeVersion | dotted text | Emulated GFE version "3.23.0.74". Clients use it only to allow 4K (anything not starting with "2."). |
| uniqueid | text (UUID) | Stable identity of this host, persisted across restarts. Mandatory; use it to decide which machine answered. |
| HttpsPort | integer | HTTPS port (base - 5). |
| ExternalPort | integer | HTTP port (base). Absent on NVIDIA servers; absence means "use the port you used". |
| MaxLumaPixelsHEVC | integer text | "1869449984" when HEVC is available, "0" otherwise. |
| mac | text | Over HTTPS: the MAC of the interface that served the request. Over HTTP: the placeholder 00:00:00:00:00:00, which clients must ignore (do not overwrite a stored MAC with it). |
| LocalIP | text | See section 2. |
| ServerCodecModeSupport | integer | Bit mask, see below. |
| PairStatus | 0 or 1 | 1 only over HTTPS when the identifier parameter was present (the certificate already passed). Always 0 over HTTP, so use HTTPS to learn the true pair state. |
| currentgame | integer | Id of the running app, 0 if none. HTTP always reports 0. |
| currentgameuuid | text | UUID of the running app, empty if none (Apollo extra). |
| state | text | "SUNSHINE_SERVER_BUSY" when an app is running, else "SUNSHINE_SERVER_FREE". Mandatory. A client treats "currentgame" as meaningful only when the state ends with "_SERVER_BUSY". A state containing "MJOLNIR" would mean an NVIDIA server (never the case here). |
| Permission | integer text | HTTPS: bit mask of the calling client's permissions (Apollo extra), see below. HTTP: "0". |
| ServerCommand | repeated text | HTTPS only, only if the client holds the server-command permission and the host has commands configured: one element per command name (Apollo extra). |
| VirtualDisplayCapable | bool text | Windows hosts, HTTPS only (Apollo extra). |
| VirtualDisplayDriverReady | bool text | Windows hosts, HTTPS only. True means the virtual display driver works (always true for clients with no action permission). |

Codec support mask ("ServerCodecModeSupport"). Bit 0 is always set.

| Bit value | Meaning | Set when |
|---|---|---|
| 0x00000001 | H.264 | always |
| 0x00000100 | HEVC Main 8-bit | host HEVC mode is 2 or more |
| 0x00000200 | HEVC Main10 | host HEVC mode is 3 |
| 0x00010000 | AV1 Main 8-bit | host AV1 mode is 2 or more |
| 0x00020000 | AV1 Main10 | host AV1 mode is 3 |
| 0x00040000 | H.264 High 4:4:4 8-bit | last encoder probe supports 4:4:4 for H.264 |
| 0x00080000 | HEVC RExt 4:4:4 8-bit | HEVC available and 4:4:4 supported for HEVC |
| 0x00100000 | HEVC RExt 4:4:4 10-bit | HEVC Main10 available and 4:4:4 supported for HEVC |
| 0x00200000 | AV1 High 4:4:4 8-bit | AV1 available and 4:4:4 supported for AV1 |
| 0x00400000 | AV1 High 4:4:4 10-bit | AV1 Main10 available and 4:4:4 supported for AV1 |

HDR: the server info has no HDR field. Per-app HDR is signalled in the app list ("IsHdrSupported" is 1 only when the host reports HEVC mode 3, i.e. 10-bit capable) and requested in launch. The 10-bit bits of the mask are the real capability indicator. The mask can change after the host re-probes its encoders at launch/resume time, so refresh it when a stream starts.

Permission mask (Apollo extension; Sunshine: unverified):

| Bit value | Permission |
|---|---|
| 0x00000100 | controller input |
| 0x00000200 | touch input |
| 0x00000400 | pen input |
| 0x00000800 | mouse input |
| 0x00001000 | keyboard input |
| 0x00010000 | set host clipboard |
| 0x00020000 | read host clipboard |
| 0x00040000 | file upload |
| 0x00080000 | file download |
| 0x00100000 | run server commands |
| 0x01000000 | list apps |
| 0x02000000 | view streams |
| 0x04000000 | launch apps |

A newly paired client gets 0x03000000 (list and view) unless the host's stored client list is empty when pairing finishes, in which case it gets everything. That list survives host restarts. A client with only list and view gets 403 "Permission denied" from launch (when nothing is running) and from cancel, while resuming the app that is already running works. The administrator can change the rights later. The host applies a typed PIN to any one pending pairing, so two clients pairing at the same moment can get crossed.

Pair state for the client: PairStatus equal to "1" means paired, anything else not paired. A client with a pinned certificate whose HTTPS probe fails with a certificate mismatch or a 401 should treat the host as needing re-pairing.

### 6. Pairing

Pairing proves that the user saw a 4-digit PIN on one side and typed it on the other, and exchanges certificates. It is four phases over HTTP plus one confirmation over HTTPS. All requests are GET /pair with the two common parameters, "devicename" and "updateState=1" (the reference client sends both on every phase; the host requires "devicename" in phase 1). Use the same identifier in all phases; the host keys the session on it. The PIN is a four-digit decimal string.

#### 6.1 Primitives

| Item | Definition |
|---|---|
| Hash | SHA-256, always, on this host (32-byte output); the host never uses SHA-1. Selection on the client side: first number of "appversion" 7 or higher means SHA-256 (what this host reports); below 7 means SHA-1 (20-byte output, irrelevant to this host). |
| Salt | 16 random bytes generated by the client per pairing. |
| AES key | The first 16 bytes of the hash of (salt bytes, then the four ASCII PIN characters). |
| Cipher | AES-128, ECB mode, no padding. Every plaintext in the exchange is a multiple of 16 bytes (16, 32, 48), so ciphertext length equals plaintext length. |
| Certificate signature | The raw signature bytes carried inside an X.509 certificate (its signature bit string; 256 bytes for RSA 2048), not something the client computes. Used as opaque data inside hashes. |
| Signature | SHA-256 with the signer's private key (RSA PKCS#1 v1.5 for RSA keys; the reference client also handles ECDSA keys; the host path for non-RSA client keys is unverified). |
| Hex | The host emits uppercase and accepts either case. |

#### 6.2 Client certificate requirements

1. The reference client creates one self-signed X.509 certificate with a freshly generated RSA 2048 key, SHA-256 with RSA signature, subject and issuer "NVIDIA GameStream Client", a random positive 8-byte serial, valid from now for 20 years. It is created once and kept; losing it means pairing again.
2. The certificate is sent as PEM text (BEGIN and END lines included) with LF-only line endings. The PEM text bytes are hex encoded, so the parameter is a long hex string.
3. The host does not check key type, size, validity dates or subject; it needs only that the PEM parses. It stores the PEM text (6.5).
4. The same certificate and key are later presented as the TLS client certificate on the HTTPS port.

#### 6.3 Phases

Phase 1: "getservercert" (blocks until the PIN is supplied)
1. Client sends: phrase=getservercert, salt (32 hex chars), clientcert (hex of the PEM).
2. The host creates a pairing session keyed on the identifier and holds the response open. The user enters the same PIN on the host (web UI or API) with an optional friendly name; the host then derives the AES key from the salt and PIN and answers.
3. The request must have no read timeout (the reference client waits indefinitely).
4. Host answers: paired=1, plaincert = hex of the host certificate PEM text, status 200.
5. The client parses and keeps the plaincert and from then on pins it for TLS to this host.
6. Errors: salt shorter than 32 hex characters gives 400 "Salt too short" (only the first 32 characters are used). Pairing disabled in host settings gives 403 "Pairing is disabled for this instance". Missing identifier gives 400 "Missing uniqueid parameter".
7. If another pairing is already waiting, NVIDIA servers return an empty plaincert and the reference client reports "pairing already in progress" after sending unpair. Whether this host can produce an empty plaincert is unverified; a second phase-1 from the same identifier reuses the old record and is most likely rejected as out of order (inference, unverified).

Phase 2: "clientchallenge"
1. The client generates a 16-byte random challenge, encrypts it with the AES key, and sends it hex encoded as "clientchallenge" (32 hex chars).
2. The host decrypts it, then hashes: the decrypted challenge (16 bytes), the host certificate's signature bytes, and a freshly generated 16-byte server secret. It also generates a 16-byte server challenge.
3. Host replies paired=1 and "challengeresponse" = hex of AES-encrypt(hash (32 bytes) followed by server challenge (16 bytes)), 48 bytes (96 hex chars).
4. The client decrypts it. The first 32 bytes are the host's response hash (keep for verification); the next 16 are the server challenge.

Phase 3: "serverchallengeresp"
1. The client generates a 16-byte random client secret and hashes: server challenge (16), its own certificate's signature bytes, client secret (16). It encrypts that 32-byte hash and sends it as "serverchallengeresp" (64 hex chars).
2. The host decrypts and stores it, and signs its server secret (16 bytes) with the host private key (SHA-256, RSA).
3. Host replies paired=1 and "pairingsecret" = hex of the 16-byte server secret followed by the signature (256 bytes), 272 bytes (544 hex chars).

Client verification after phase 3, before phase 4, in this order:
1. Split pairingsecret: first 16 bytes are the server secret, the rest is the signature.
2. Verify the signature over the server secret with the public key of the host certificate from phase 1 (SHA-256). Failure means possible man-in-the-middle: abort, report failure.
3. Hash: the client's own challenge from phase 2 (16 bytes), the host certificate's signature bytes, the server secret. Compare with the 32-byte response hash from phase 2. A mismatch means the PIN was wrong: abort, report wrong PIN. This is the only place a wrong PIN is detected.
4. On any abort the reference client sends GET /unpair over HTTP (see 6.6) and ignores the outcome.

Phase 4: "clientpairingsecret"
1. The client sends "clientpairingsecret" = hex of the 16-byte client secret followed by its signature over that secret (SHA-256, client private key).
2. The host requires more than 16 bytes, parses the stored client certificate, recomputes the hash of (server challenge, client certificate signature bytes, client secret) and compares it to the hash decrypted in phase 3, and verifies the client's signature with the client certificate's public key. Both must hold.
3. Success: the host stores the certificate (6.5), deletes the session, replies paired=1, status 200. Failure: paired=0 with status 200 (not an error code), session deleted.
4. Host defect, in the Apollo v0.4.6 source: on the success path the host erases the session entry from its map and then still reads the erased session to remove it again. On the lab host this crashes the process (access violation) in 5 of 30 pairings (10 of 30 in a second run). The client sees its phase 4 request reset about half a second after sending, and nothing answers afterwards. The host has already stored the client by then. Fixed on our side by Apollo patch 0009 in `apollo-patches/` (the session is erased once, at the end; 0 crashes in 30 pairings on the patched build, 5 in 20 on the unpatched one); upstream Apollo still has the defect. A client cannot prevent it on an unpatched host; after a reset in phase 4 it should wait for the host to be started again and pair from phase 1 (our live test unpairs all clients first, so the stored entry does not get in the way).

Confirmation over HTTPS ("pairchallenge")
1. The client opens TLS to the HTTPS port with its certificate, trusting the pinned host certificate, and sends phrase=pairchallenge.
2. Host replies paired=1, status 200. The reference client treats pairing as complete only after this; it is a certificate and connectivity check and the host does nothing else.

Errors in any phase: HTTP 200 with root status_code 400, status_message naming the problem ("Out of order call to ...", "Cipher key not set", "Client pairing secret too short", "Invalid client certificate", "Invalid uniqueid" when no session exists), element paired=0, and the session is deleted, so the client restarts from phase 1. A request matching no phase gives 404 "Invalid pairing request". Phases must be in order.

Where the user enters the PIN: the host's web UI or API accepts exactly four digits and an optional device name, which replaces the name sent by the client.

#### 6.4 One-time-password pairing (Apollo extension; Sunshine: unverified)

Purpose: pair without the human PIN step, using a pre-shared passphrase.
1. On the host an administrator posts a passphrase (at least 4 characters) and an optional device name to the host web API. The host generates a random four-digit numeric PIN, remembers passphrase and name, and returns the PIN. It is valid 180 seconds and for one use.
2. PIN and passphrase reach the client out of band.
3. In phase 1 the client adds a parameter "otpauth" whose value is the uppercase hex of SHA-256 over the concatenation of: the PIN text, the salt exactly as sent in the "salt" parameter (hex text), the passphrase. The host compares text against its own uppercase hex, so send uppercase hex for the digest, and hash the salt string in the same case as you send it.
4. If it matches, the host answers phase 1 at once (no human wait) using the OTP as the PIN, adopts the stored device name if any, and invalidates the OTP. The client derives the AES key from that same PIN and continues with phase 2.
5. No active or an expired OTP gives status 503 "OTP auth not available." and clears it. A wrong digest still answers phase 1 as success (with a random PIN); the client then fails at the phase-3 verification, which it should report as a wrong PIN or bad passphrase.

#### 6.5 Host storage and names

1. After phase 4 the host stores in its state file: the client certificate (PEM), a freshly generated UUID for the client, the device name, a permission mask, and per-client options; also its own unique id. A duplicate certificate is stored once.
2. The device name is taken from "devicename"; the literal "roth" is shown as "Legacy Moonlight Client". Round brackets in the name become square brackets. A repeated name gets " (2)", " (3)" appended on save.
3. A client should send a meaningful device name.

#### 6.6 Unpair

1. The reference client calls GET /unpair on the HTTP port.
2. This host has no such route (answers 404), so the call has no effect; a client must catch the error and not depend on it. The host drops its in-progress session by itself when a phase fails.
3. Removing a paired client is a host-side action (web UI or API, by client UUID, or all clients). Removing a client stops its running stream; removing the last client terminates the running app.
4. A client removed host-side learns of it when HTTPS requests start answering 401.

### 7. App list

Request: GET /applist over HTTPS. Response: root with status_code 200 and a sequence of "App" elements:

| Element | Meaning |
|---|---|
| AppTitle | Display name. May carry an invisible prefix of zero-width characters U+200B / U+200C encoding the app's position, so an alphabetical sort keeps host order. The host adds it only when its legacy-ordering setting and the client's own setting are both on. |
| ID | Integer text, a non-negative 32-bit number derived from a checksum of name and image. Mandatory: the reference client drops apps without a parsable ID. |
| IsHdrSupported | "1" when the host can do 10-bit HEVC, else "0". |
| UUID | Apollo extra: stable text UUID of the app; can be used to launch. |
| IDX | Apollo extra: index in the host list. |

Behaviour:
1. A client with none of the list, view or launch permissions gets one placeholder App titled "Permission Denied", id 114514, empty UUID, instead of an error.
2. The list can contain special entries when input-only mode is enabled: a remote-input entry (UUID 8CB5C136-DA67-4F99-B4A1-F9CD35005CF4) and a "Terminate" entry (UUID E16CBE1B-295D-4632-9A76-EC4180C857D3, shown only while an app runs). Launching Terminate (by id or UUID) stops the running app and answers status 410 "App terminated." (not an error to show).
3. While input-only mode is on and some other app runs, the host hides everything except the running app, the remote-input entry and the Terminate entry.
4. The reference client rejects a document whose root element is not closed.

### 8. Box art

Request: GET /appasset over HTTPS with appid (decimal id), AssetType=2, AssetIdx=0 (the last two are sent by the reference client and ignored by the host).

Response: HTTP 200, Content-Type image/png. If the app has no image, or the image is not a PNG or is missing, or the id is unknown, the host serves a default box image. A caller with none of the list/view/launch permissions gets real HTTP 401.

### 9. Launch and resume

#### 9.1 Choosing the verb

1. If server info shows no running app, the client calls "launch".
2. If the same app is running ("currentgame" equals the app id), the client calls "resume". This host also accepts "launch" for the running app and treats it as a resume.
3. If a different app is running, launch answers 400 "An app is already running on this host"; the client should offer quit first.

#### 9.2 Request

GET /launch or GET /resume over HTTPS, with the common parameters and:

| Parameter | Required | Content |
|---|---|---|
| appid | launch: yes, unless appuuid is given | Decimal app id. |
| appuuid | alternative (Apollo extra) | App UUID. |
| mode | no, but strongly advised | "WIDTHxHEIGHTxFPS" decimal, e.g. 1920x1080x60. If the FPS number is below 1000 the host multiplies it by 1000 (60 and 60000 are equal; fractional values such as 59.94 work). If parsing fails the host uses 1920x1080 at 60. A client may have a display mode overridden host-side, in which case this is ignored. (The reference client sends FPS 0 when talking to NVIDIA's own server for rates above 60; not applicable here.) |
| sops | no (default 0) | 1 asks the host to optimise display/game settings for the stream, else 0. |
| rikey | yes | 16-byte AES key for the control/input streams as 32 hex chars; also the key for encrypted RTSP when enabled. |
| rikeyid | yes | Decimal unsigned 32-bit integer; the host puts it big-endian in the first 4 bytes of a 16-byte IV (rest zero). |
| localAudioPlayMode | launch: yes. resume: optional, used only when no session is active | 1 keeps audio playing on the host too; 0 mutes the host. |
| surroundAudioInfo | no (default 196610) | Integer: channel mask in the high 16 bits, channel count in the low 16 bits. The default 196610 (0x00030002) is stereo. |
| surroundParams | no (Apollo extra) | Free-form text with a custom surround mapping. The reference client does not send it. |
| gcmap | no (default 0) | Bit mask of attached gamepads (bit n for slot n). The reference client also sends the same value as "remoteControllersBitmap" (ignored). |
| hdrMode | no (default 0) | 1 requests HDR. The reference client also adds clientHdrCapVersion=0, clientHdrCapSupportedFlagsInUint32=0, clientHdrCapMetaDataId=NV_STATIC_METADATA_TYPE_1, clientHdrCapDisplayData=0x0x0x0x0x0x0x0x0x0x0, all ignored by this host. HDR also needs a 10-bit codec in the later RTSP negotiation. |
| corever | no (default 0) | Client core version. 1 or more enables encrypted RTSP (session URL scheme becomes "rtspenc://"). The reference client sends corever=1. |
| virtualDisplay | no (Apollo extra, default 0) | 1 asks for a virtual display (also forced on host-side for some clients). |
| scaleFactor | no (Apollo extra, default 100) | Display scale percentage for the virtual display. |
| additionalStates, gcpersist | ignored | Sent by the reference client (additionalStates=1; gcpersist 0 or 1). |

Bit rate, codec choice, packet size, FEC and similar settings are not in the HTTP request; they are carried in the RTSP exchange.

Resume requires rikey and rikeyid only; it reads the same optional parameters through the same routine.

Permissions: launching with nothing running needs the launch permission; launching or resuming the already-running app needs either view or launch.

#### 9.3 Response

Launch: status_code 200, "gamesession" = 1, "sessionUrl0" = "rtsp://" (or "rtspenc://" when corever was 1 or more) + the host address as seen on the connection (IPv6 in brackets) + ":" + RTSP port. Client success rule: gamesession is not "0".

Resume: status_code 200, "sessionUrl0" as above, "resume" = 1. Client success rule: resume is not "0".

OUR client rule (not the reference client's): the address inside sessionUrl0 is not used. Only its scheme, port and any path are kept, and the host is the one the HTTP requests went to (IPv6 in brackets), for RTSP and for the video, audio and control flows too. The address in the reply is the host's own view of the connection; behind a local forwarder (which the host sees as 127.0.0.1) it names this PC, not the forwarder, and dialling it would miss the host.

If sessionUrl0 is missing (very old servers), assume RTSP port 48010 and the plain scheme. The "rtspenc" scheme tells the client RTSP messages must be encrypted (key = rikey).

#### 9.4 Errors a client must handle

| status_code | Host message | Cause |
|---|---|---|
| 400 | Missing a required launch parameter / Missing a required resume parameter | rikey, rikeyid, localAudioPlayMode, or appid/appuuid absent. |
| 400 | An app is already running on this host | A different app is running. |
| 401 | The client is not authorized. Certificate verification failed. | Certificate not paired (any HTTPS endpoint). |
| 403 | Permission denied | Launch/view permission missing. |
| 403 | Encryption is mandatory for this host but unsupported by the client | Host requires encryption for this network class and corever was below 1. |
| 404 | Cannot find requested application | Unknown id or UUID. |
| 410 | App terminated. | The Terminate entry was launched. |
| 503 | Failed to initialize video capture/encoding. Is a display connected and turned on? | Encoder probe failed. |
| 503 | No running app to resume | Resume with nothing running. |
| other nonzero | Failed to start the specified application | Process launch failed; the code comes from the launcher. |

Failure replies usually also carry gamesession=0 or resume=0. Encryption policy is per network class on the host: never, opportunistic or mandatory, set separately for LAN (default never) and WAN (default opportunistic).

### 10. Quit

1. Request: GET /cancel over HTTPS, no further parameters. Needs the launch permission, otherwise 403 "Permission denied".
2. The host stops all streaming sessions, terminates the running app, restores display settings and answers "cancel" = 1, status 200. It answers 1 even when nothing was running.
3. A client treats "cancel" = 0 as failure. Newer NVIDIA servers return success even when the caller was not the launcher; the reference client therefore re-reads server info and, if an app is still running, reports synthetic error 599 meaning another client's stream cannot be quit. This host terminates unconditionally, so that check normally passes.
4. The host cannot tell sessions apart, so a client that ends its own stream asks server info first and cancels only while the host still runs the app it launched, and never after the host ended the stream itself (its termination message). Two devices streaming the same app on a host that allows it cannot be told apart.

### 11. Clipboard actions (Apollo extension, HTTPS; Sunshine: unverified)

1. GET and POST /actions/clipboard with parameter type=text. GET returns the host clipboard text as the body; POST sets it from the request body.
2. Needs view or launch permission plus clipboard-read (GET) or clipboard-set (POST), and the caller must have an active stream session. Failures are real HTTP errors: 401 permission, 400 unsupported type, 403 no active session, 500 failure to set.
## RTSP session negotiation

RTSP is the control-plane handshake that runs after the HTTPS launch/resume call and before any UDP media flows. It tells the client which UDP ports to use, hands it the identifiers it must echo in the media/control connections, and carries the client's complete stream configuration to the host. Everything below describes Apollo (host) and a modern GameStream-protocol client (app version major 7, "Sunshine" server flavour, i.e. a negative fourth version component).

### 1. Transport

| Aspect | Apollo behaviour |
|---|---|
| Carrier | Plain TCP. One listener, no UDP. |
| Port | Base port + 21. With the default base 47989 this is 48010. Base port is configurable on the host; the real value is always the one embedded in the launch response's session URL. |
| One request per connection | The host answers exactly one request on a connection and then shuts the socket down in both directions. The client therefore opens a fresh TCP connection for every request and reads the response until the host closes. |
| Response framing | Host responses carry no length header on plaintext; end of response = connection close. The client caps a response at 1 MiB, connects with a 10 s timeout, waits at most 15 s for response data, and on "connection refused" retries every 500 ms for up to about 10 s. |
| Pending-session gate | The host only keeps a connection open if a launch has just been accepted and is still pending. A connection arriving with no pending session is closed immediately without a reply. The pending session expires after the host's ping timeout (default 10 s, host option) if the handshake never completes. Only one pending launch is held at a time. |
| Message size cap | The host reads each request into a fixed 2048-byte buffer. A request (including headers and SDP body, and for encrypted messages the 24-byte envelope) that does not fit is rejected with 400 and the connection is closed. The ANNOUNCE body must stay well below this. |
| Legacy variant | Old GFE servers (app version major 5 to 7 with third component below 404) used RTSP carried inside a reliable-UDP (ENet) session with a different URL scheme (an "rtspru" scheme), where the body is sent as a separate packet. Apollo does not implement this. A new client may skip it entirely. Modern GFE 3.22+ also uses TCP. |

### 2. Obtaining the target URL and deciding on encryption

1. In the HTTPS launch (or resume) request, the client sends its AES key and key id (see the launch section of the spec) and a core-version query parameter with value 1. A value of 1 or higher tells the host "this client supports RTSP encryption". The reference client always sends 1.
2. The host's launch response contains a session URL element. The scheme is the encrypted-RTSP scheme (literal text "rtspenc://") when the client sent core-version >= 1, otherwise "rtsp://". After the scheme come the host's local address (URL-escaped; IPv6 in brackets), a colon, and the RTSP port.
3. The client turns on RTSP encryption iff the returned URL contains "rtspenc://". If the host omitted the URL or it cannot be parsed, the client builds one itself, using the plain scheme and the connection address.
4. The authority in the URL is also used as the value of the Host header on every request (see 3). The reference client deliberately replaces it with 0.0.0.0 when it does not want high-quality stereo audio (see section 6). In that case the target URL it uses in the request line is built from 0.0.0.0 as well.

### 3. Message format and common headers

Requests and responses use standard RTSP/1.0 text framing: a start line, "Name: value" header lines, a blank line, an optional body. Lines end with CR LF. The protocol token must be exactly "RTSP/1.0" or the message is rejected as malformed.

Header names the host matches are case-sensitive in the places that matter: the body length header must be spelled with a lowercase l ("Content-length") or the host will not wait for the body; the sequence header must be "CSeq".

Common request headers sent by the client on every request:

| Header | Value |
|---|---|
| CSeq | Integer starting at 1 and incremented by one per request. The host echoes it back in every response (including error responses). |
| X-GS-ClientVersion | Integer RTSP client version: 10 for app major 3, 11 for 4, 12 for 5, 13 for 6, 14 for 7 and above. Apollo does not read it. The same number is also placed in the SDP origin line. |
| Host | The URL authority from section 2 (omitted only for the legacy UDP variant). |

Host response format: start line "RTSP/1.0 <code> <text>", then headers, then blank line, then optional body. Every host response contains "CSeq: <echo>". Responses with a body (only DESCRIBE) carry no Content-length header.

### 4. Request sequence (modern client, app version >= 7.1.431)

The client performs these seven requests in order, each on its own TCP connection. Any non-200 status or transport failure aborts the whole stream start (the client surfaces the status code or socket error as the failure code).

| # | Method | Request target | Extra request headers | Purpose |
|---|---|---|---|---|
| 1 | OPTIONS | the session URL | none | Liveness probe. Host replies 200 with only the CSeq header. |
| 2 | DESCRIBE | the session URL | Accept: application/sdp; If-Modified-Since: Thu, 01 Jan 1970 00:00:00 GMT | Fetch host capabilities as SDP attributes (section 5). |
| 3 | SETUP | streamid=audio/0/0 | Transport: unicast;X-GS-ClientPort=50000-50001; If-Modified-Since as above | Learns audio port and audio ping payload; creates the session id. No Session header on this first SETUP. |
| 4 | SETUP | streamid=video/0/0 | Session: (id from step 3); Transport and If-Modified-Since as above | Learns video port and video ping payload. |
| 5 | SETUP | streamid=control/13/0 | same as step 4 | Learns control port and the control connect data. |
| 6 | ANNOUNCE | streamid=control/13/0 | Session; Content-type: application/sdp; Content-length: (byte length of body) | Delivers the SDP body (section 7). Host starts the streaming session if accepted. |
| 7 | PLAY | / | Session | Host replies 200 with only CSeq; it does nothing else (everything was started at ANNOUNCE). |

Notes on the request targets:
- The host looks at the target of a SETUP only for the text between the first "=" and the next "/" (that is, the stream name). It accepts exactly "audio", "video" and "control"; anything else gets 404. The trailing numbers (/0/0, /13/0) are ignored by Apollo. An unknown request method (anything other than the five above, for example TEARDOWN) gets 404 NOT FOUND.
- The stream order audio, video, control is what the reference client does; Apollo does not enforce order, and it does not check the Session header on later requests. Apollo does not validate the Transport header on SETUP.
- Older server generations used other target spellings (plain "streamid=audio", "streamid=video", a "streamid=control/1/0" target for control on app versions before 7.1.431, separate PLAY requests for video and audio, and no control SETUP below app major 5). They are irrelevant for Apollo, which always behaves as a current-generation server.
- The client sends the PLAY target as a bare slash for 7.1.431+; the host ignores the target.

### 5. Response data the client must read

**OPTIONS response**: status only.

**DESCRIBE response** (body is SDP-style attribute text, one "a=" line per entry, line-feed separated; the host also emits some non-"a=" lines; the client finds things by substring search of the whole body rather than by a strict parser):

| Body content | Meaning and client use |
|---|---|
| a=x-ss-general.featureFlags:N | Host feature bitmask (N is decimal), currently pen/touch support (bit 0x01) and controller-touch support (bit 0x02). Absent means 0. Client stores it as the host's feature flags. |
| a=x-ss-general.encryptionSupported:N | Bitmask of encryption features the host can do: 0x01 control stream v2 encryption, 0x02 video encryption, 0x04 audio encryption. Apollo always reports 0x01 and 0x04; adds 0x02 unless the host's encryption mode for this client's network (LAN vs WAN setting) is "never". Absent means 0. |
| a=x-ss-general.encryptionRequested:N | Bitmask of features the host demands. Apollo always requests 0x01; if the host's mode for this client's network is "mandatory" it also requests 0x02 and 0x04. Absent means 0. |
| a=x-nv-video[0].refPicInvalidation:1 | Present when the active encoder is one whose fixed feature list has reference-frame invalidation (Apollo: only the Windows NVENC encoder, video.cpp:517, 2830, rtsp.cpp:813). It is not a check of what the GPU can do: on a GPU whose NVENC lacks the capability (nvenc_base.cpp:211) the attribute is still sent and every request ends as an IDR frame. Client detects it by the presence of the attribute name anywhere in the body. |
| a=rtpmap:98 AV1/90000 | Present unless AV1 is disabled on the host. Client checks for the text "AV1/90000". |
| sprop-parameter-sets=AAAAAU | Present unless HEVC is disabled on the host. This is a leftover marker (a base64 HEVC VPS prefix) the client searches for to decide HEVC is available. |
| a=fmtp:97 surround-params=<digits> | Opus multistream layouts, see below. |

Codec decision (client side): AV1 is chosen if the client allows AV1 and the AV1 marker is present; else HEVC if allowed and the HEVC marker is present; else H.264. Within a codec family the exact profile (8-bit/10-bit, 4:4:4) is then picked from the codec-support bitmask the host reported in the HTTP serverinfo response (separate spec section) intersected with what the client wants, in the order: AV1 4:4:4 10-bit, AV1 main 10-bit, AV1 4:4:4 8-bit, AV1 main 8-bit; HEVC 4:4:4 10-bit, HEVC main 10-bit, HEVC 4:4:4 8-bit, HEVC main; H.264 4:4:4 8-bit, H.264 main. The DESCRIBE body only gates the codec family; the profile is not in DESCRIBE.

If the client then asks for a codec the host disabled, the host answers ANNOUNCE with 400 (see section 8).

**Audio surround parameters.** Each "surround-params" line has the form: prefix "a=fmtp:97 surround-params=" followed by a digit string: channel count (one digit, 2, 6 or 8), then the number of Opus streams (one digit), then the number of coupled streams (one digit), then one digit per channel giving that channel's mapping index. Apollo's DESCRIBE emits lines in this order:
1. If the launch carried a custom surround-params string (a launch argument that the reference client does not send), that string twice (as normal and high-quality entries).
2. Then six lines, one per built-in layout, in the order: stereo normal, stereo high-quality, 5.1 normal, 5.1 high-quality, 7.1 normal, 7.1 high-quality. Built-in values: stereo is 2 channels, 1 stream, 1 coupled; 5.1 normal is 6/4/2; 5.1 high is 6/6/0; 7.1 normal is 8/5/3; 7.1 high is 8/8/0.

The client, for a requested channel count of 6 or 8, finds the first line starting with "a=fmtp:97 surround-params=" plus that channel digit (this is the normal-quality layout) and the next such line (the high-quality layout; its presence means high-quality surround is available). For stereo the client uses a fixed built-in layout (1 stream, 1 coupled, mapping 0,1) and ignores these lines. If no line is present for 6 channels the client falls back to a fixed 5.1 layout (4 streams, 2 coupled, mapping 0,4,1,5,2,3); for 8 channels without a line the handshake fails. The sample rate is always 48000.

Channel-order quirk: the host rotates the normal-quality 5.1/7.1 mapping so the client will have to un-rotate it. The client, when it parses the normal-quality line for 6 or 8 channels, moves the last mapping entry to index 3 and shifts the entries from 3 onward up by one. For 5.1 the host's and client's transformations are exact inverses. For 7.1 the host's rotation operates only on indices 3 to 5 (it uses the number of layouts, 6, as the range end rather than 8), so the client's inverse does not restore the original order: this looks like a host bug that GFE-era clients inherit. Unverified whether 7.1 normal-quality ordering is correct in practice; the high-quality 7.1 line is not rotated.

### 6. SETUP response data

Each SETUP response is 200 with these headers (exactly these and no others):

| Header | Value |
|---|---|
| CSeq | echo |
| Session | The constant text "DEADBEEFCAFE;timeout = 90". The client keeps only the token before the first semicolon ("DEADBEEFCAFE") and sends it back as the Session header on later requests. Apollo does not check it and does not actually enforce a 90 s timeout. The client requires the header to be present on the audio SETUP and fails otherwise. |
| Transport | "server_port=<port>". Only this form is produced; there is no "unicast;" prefix. The client finds the substring "server_port=" and parses an integer 1 to 65535. If parsing fails the client falls back to well-known defaults 48000 (audio), 47998 (video), 47999 (control). |
| X-SS-Ping-Payload | On audio and video SETUPs: 16 hex characters (8 random bytes, hex-encoded as ASCII text; one value per launch, same for audio and video). The client copies the 16 characters verbatim into a field it later sends as the first bytes of its UDP ping packets to the host's audio and video ports. A value whose length is not exactly 16 is ignored (treated as all zero). |
| X-SS-Connect-Data | On the control SETUP only: a decimal unsigned 32-bit random number (one per launch). The client parses it with base auto-detect and passes it as the connect-data field in the control connection request (ENet connect). Absent means 0. |

Ports (default base 47989): video = base + 9 = 47998, control = base + 10 = 47999, audio = base + 11 = 48000. These ports are re-derived from the base port on the host; always use what SETUP returns.

The ping payload and connect data are random values generated per launch; they let the host tell clients apart on the shared UDP ports.

### 7. ANNOUNCE: the stream configuration body

The body is SDP-shaped text. Only two kinds of line matter to Apollo: lines beginning "s=" (client name, informational) and lines beginning "a=". Lines are separated by CR and/or LF; the host splits on both. An attribute line is "a=" + name + ":" + value. A single trailing space after the value is removed. Duplicates: the first occurrence wins. Lines beginning with anything else (v=, o=, t=, m=) are ignored by Apollo.

The reference client emits: an origin line ("o=android 0 <rtsp client version> IN IPv4|IPv6 <address>"), a session name line ("s=NVIDIA Streaming Client"), all attribute lines each ending in a space and CR LF, a time line ("t=0 0"), and a media line ("m=video <video port>" followed by two spaces).

Attribute reference. "Host requires" means a missing attribute produces a 400 (section 8); "default" means the host fills in the shown value when omitted. All values are decimal text. "Client sends" describes the reference client in the current-generation (app major 7) Sunshine case.

| Attribute name | Host requires? | Value and meaning |
|---|---|---|
| x-nv-video[0].clientViewportWd | required | Requested stream width in pixels. |
| x-nv-video[0].clientViewportHt | required | Requested stream height in pixels. |
| x-nv-video[0].maxFPS | required | Frames per second, integer (the reference client sends the plain fps). The host also accepts fractional rates expressed as fps*1000 (anything above 1000 is treated as thousandths of fps); a value above 4000 is additionally divided by 1000 and rounded to give the integer frame rate, which is how very-high/fractional rates are signalled. The host's behaviour with a "limit framerate" option differs: it then uses the rate chosen at launch for encoding and scales bitrate if the announced rate is a multiple of it (a host-side "warp" mode, Apollo-specific). |
| x-nv-video[0].packetSize | required | Video RTP payload block size in bytes, a multiple of 16 (reference client: from its config, typically 1392). If the client enables video encryption it subtracts the 32-byte encryption header size (12-byte IV + 4-byte frame number + 16-byte tag) from it first. |
| x-nv-video[0].videoEncoderSlicesPerFrame | required | Slices per frame (1 or more). Client sends 1 unless the decoder declares slice capability. |
| x-nv-video[0].maxNumReferenceFrames | required | Maximum reference frames. 0 means "host's choice"; 1 forces a single reference frame. Client sends 0 if its decoder supports reference-frame invalidation, otherwise 1. Apollo (nvenc_base.cpp:265-277): a value above 0 is the encoder's reference buffer size, 0 gives 5 (H.264, HEVC) or 8 (AV1); a frame still references only one earlier frame, the larger buffer is what an invalidation falls back on. With 1 an invalidation can never be served (see video 10). solclient sends 0 when the DESCRIBE reply has refPicInvalidation and its player can take it, else 1. |
| x-nv-video[0].encoderCscMode | default 0 | Colour: bit 0 = full range (1) vs limited (0); bits 1 and up = colour space (0 = BT.601, 1 = BT.709, 2 = BT.2020). Client puts its colour-space number in bit 1 upward and its full-range choice in bit 0. Apollo (video_colorspace.cpp:33-56): `value >> 1` picks the colour space, `value & 1` the range; the encoder writes both into the stream's VUI (nvenc_base.cpp:288-297: full-range flag and colour description). solclient sends 3 (BT.709 full range) by default and 2 (limited) with `--range limited`; the 10-bit announce stays 4 (BT.2020 limited), whose picture path takes the range from the decoder. |
| x-nv-video[0].dynamicRangeMode | default 0 | 0 = SDR/8-bit, 1 = 10-bit (HDR when the host display is also in HDR). Client sends 1 for 10-bit codecs. |
| x-nv-video[0].clientRefreshRateX100 | not read | Client display refresh rate times 100. Sent but unused by Apollo (unverified for stock Sunshine). |
| x-nv-vqos[0].bitStreamFormat | default 0 | Codec: 0 = H.264, 1 = HEVC, 2 = AV1. If 1 while the host has HEVC disabled, or 2 while AV1 is disabled, the host answers 400. |
| x-nv-clientSupportHevc | not read | 1 or 0; legacy, sent alongside bitStreamFormat. |
| x-nv-vqos[0].bw.maximumBitrateKbps | required | Video bitrate cap in kbps. Client sends 80% of its configured bitrate (minus 500 kbps when streaming remotely and bitrate above 500), capped at 100000. The host uses it only if the client did not also send a nonzero configured-bitrate attribute below; Apollo then treats it exactly like a configured bitrate (same clamp and the same FEC/audio/overhead subtractions), so it is a starting figure, not the final encoding bitrate. |
| x-nv-vqos[0].bw.minimumBitrateKbps, x-nv-video[0].initialBitrateKbps, x-nv-video[0].initialPeakBitrateKbps | not read | Same number as the maximum; legacy GFE attributes. |
| x-ml-video.configuredBitrateKbps | default 0 | The user's chosen total bitrate in kbps (Sunshine extension, sent only to Sunshine-flavoured hosts). If nonzero, the host ignores the maximum above and computes the video bitrate itself: first clamp to the host's own maximum-bitrate option if set; then divide by (1 + FEC fraction), the FEC fraction being the host's FEC percentage divided by (100 minus that percentage), applied only when the host FEC percentage is 80 or less; then subtract the audio bitrate (256 kbps per channel for high-quality audio, 96 kbps per channel otherwise, capped at 20% of the figure); then subtract 500 kbps for overhead (capped at 10% of the figure). If zero or absent the host takes the maximum-bitrate attribute as the figure and adjusts it the same way. The host's two info-level log lines, "Client Requested bitrate" and "Host Streaming bitrate", print the figure before the subtractions (the second one after the host maximum-bitrate clamp only), so on a lab host they both show the client's number; the final encoding bitrate is logged only at debug level ("Final adjusted video encoding bitrate"). Example, host defaults (FEC 20 %, no host maximum), stereo with high-quality audio, configured 10000: 10000 x 0.8 = 8000, minus 512 audio = 7488, minus 500 overhead = 6988 kbps actually encoded. Apollo's framerate-limit "warp" mode multiplies the figure by the warp factor after the log lines and before the subtractions. |
| x-nv-vqos[0].fec.minRequiredFecPackets | default 0 | Minimum FEC packets per frame. Client sends 2 on current servers (a small frame has its FEC percentage raised so at least 2 FEC packets exist). |
| x-nv-vqos[0].fec.enable, fec.repairPercent, bllFec.enable | not read | The FEC percentage is a host-side setting (host option, default 20; the client cannot choose it); the client's announce does not control it. The client always sends fec.enable=1, bllFec.enable=0. Clients must instead read FEC parameters from each video packet. |
| x-nv-vqos[0].qosTrafficType | default 5 | Non-zero means the host should apply DSCP/QoS tagging to video traffic. Client sends 5 for LAN, 0 for remote. |
| x-nv-aqos.qosTrafficType | default 4 | Same for audio; client sends 4 for LAN, 0 for remote. |
| x-nv-general.featureFlags | default 135 | Legacy GFE feature bitmask. Apollo only tests bit 0x20 ("audio encryption wanted"): if set, audio encryption is turned on. Client sends 0x87 (bits 0x01, 0x02, 0x04, plus 0x80 for input encryption, always) and also sets 0x20 when audio encryption is wanted (by client opt-in or host request). |
| x-nv-general.useReliableUdp | default 1 | Control-stream protocol selector. Value 13 means "encrypted ENet control protocol" and is what Apollo needs for any current client; Apollo only encrypts control traffic when this value is exactly 13. Client sends 13 for app >= 7.1.431. Default if omitted is 1. |
| x-ml-general.featureFlags | default 0 | Client feature bitmask for Sunshine hosts: bit 0x01 = client reports frame-loss FEC status messages; bit 0x02 = client supports session-id v1 (will use the ping payload and connect data from SETUP). Client sends 3. If 0x02 is absent the host falls back to matching UDP peers by IP address and the ASCII text "PING" for pings. |
| x-ss-general.encryptionEnabled | default 0 | Bitmask of encryption features the client turns on: 0x01 control v2, 0x02 video, 0x04 audio. Client enables 0x01 whenever the host supports it, 0x02 if the host supports it and the client opted in (or the host requested it), 0x04 likewise. If the host's mode for this client's network is "mandatory" and the result does not include both 0x02 and 0x04, the host answers 403. The host additionally ORs in 0x04 when the legacy feature flag 0x20 is present. |
| x-ss-video[0].chromaSamplingType | default 0 | 0 = 4:2:0, 1 = 4:4:4. Client sends 1 for any 4:4:4 codec profile. |
| x-ss-video[0].intraRefresh | default 0 | 1 = use intra-refresh instead of keyframes; reference client never sends it. |
| x-nv-audio.surround.numChannels | required | Audio channel count (2, 6 or 8). |
| x-nv-audio.surround.channelMask | required | Speaker bit mask as in the audio-configuration value (for example 3 for stereo, 0x3F for 5.1, 0x63F for 7.1). |
| x-nv-audio.surround.enable | not read | 1 if more than 2 channels. |
| x-nv-audio.surround.AudioQuality | required | 1 = high-quality audio mode, 0 = normal. Client sends 1 only when its bitrate is at or above 15000 kbps, it has more than 2 channels, the host advertised a high-quality layout in DESCRIBE, and the audio decoder is not slow. For stereo, quality is instead decided from the Host header (below). |
| x-nv-aqos.packetDuration | default 5 | Audio frame duration in milliseconds (the reference client sends 5 or 10: 10 only if the decoder is slow or the bitrate is below 5000 kbps and the decoder supports arbitrary durations). |
| x-nv-general.serverAddress and the video/vqos legacy attributes (rateControlMode, timeoutLengthMs, framesWithInvalidRefThreshold, videoQualityScoreUpdateTime, drc.*, enableRecoveryMode, encoderFeatureSetting) | not read | Sent by the client for GFE's benefit; Apollo ignores them. A new client may omit them (unverified whether stock Sunshine requires any). |

Ignored by Apollo v0.4.6 (the strings occur nowhere in its source, so a request carrying them is accepted and they change nothing): x-nv-video[0].initialBitrateKbps, x-nv-video[0].initialPeakBitrateKbps, x-nv-vqos[0].bw.minimumBitrateKbps, x-nv-vqos[0].rateControlMode (the host's own rate control is fixed CBR), x-nv-vqos[0].enableRecoveryMode, x-nv-video[0].clientRefreshRateX100, x-nv-vqos[0].framesWithInvalidRefThreshold, x-nv-vqos[0].timeoutLengthMs, x-nv-vqos[0].drc.enable, x-nv-vqos[0].videoQualityScoreUpdateTime, and the launch field additionalStates. Attributes the host does read are given a default before the request is handled (rtsp.cpp:973-981) or are required (rtsp.cpp:1001-1021).

Stereo audio quality: when numChannels is 2, the host overrides the AudioQuality attribute using the request's Host header: if the Host header contains the text "0.0.0.0" the audio is normal quality (96 kbps total), otherwise it is high quality (512 kbps total). A client that wants low-bitrate stereo should therefore send 0.0.0.0 in Host; one that wants high-bitrate stereo should send anything else (the reference client sends the real URL authority).

Custom surround parameters: if the launch carried custom surround-params with 6 or 8 channels and the announced channel count matches, the host uses them (it validates the digit string); this has no effect for 2 channels. Reference client does not send this launch argument.

Host-session side effects at ANNOUNCE: the host validates the codec and encryption rules (section 8), then creates the streaming session, binds its UDP sockets and starts the audio and video threads, which wait for the client's UDP pings. The ping timeout (default 10 s) starts at this point. After a 200, the client opens the control connection, then pings the audio and video ports with the ping payloads received in SETUP. A host that is in "input only" mode will skip A/V encoding.

### 8. Encrypted RTSP

Applies iff the launch carried core-version >= 1. If encryption is on, every request and every response is encrypted; a plaintext message on an encrypted session is rejected with 400 and the connection is closed.

Envelope (all multi-byte fields big-endian):

| Field | Offset | Size | Meaning |
|---|---|---|---|
| Type and length | 0 | 4 | 0x80000000 OR the length of the encrypted payload in bytes (equal to the plaintext length). Receivers clear the top bit to get the length. |
| Sequence number | 4 | 4 | Message counter used to build the IV. |
| Authentication tag | 8 | 16 | AES-GCM tag. |
| Ciphertext | 24 | length from the first field | The whole plaintext RTSP message: start line, headers, blank line and body, all encrypted together (no part of it is sent in the clear). |

Cipher: AES-128-GCM with the same 16-byte key given to the host at launch (the "rikey"; the one also used for the control stream). No padding. The reference code passes no additional authenticated data (unverified for stock Sunshine).

IV construction (12 bytes): bytes 0 to 3 = the sequence number in little-endian byte order (the client explicitly writes LE; the host copies the machine-native integer, which is LE on x86/ARM); bytes 4 to 9 = zero; byte 10 = ASCII "C" (0x43) for client-to-host messages or "H" (0x48) for host-to-client messages; byte 11 = ASCII "R" (0x52).

Counters: the client's counter starts at zero and is incremented before use, so its first request carries sequence 1; the host's response counter likewise starts at 0 and is incremented before each response, so its first response carries 1. Counters are per direction and keep running across the separate TCP connections (the 7 requests use sequence numbers 1 to 7 and the responses also 1 to 7). The host does not enforce that the client's sequence numbers are increasing; it uses whatever sequence number the message carries to rebuild the IV. The client does not enforce it either; it takes the response's sequence number for the IV.

Reading: the client reads until close, then verifies that the total length equals 24 plus the length field, with the top bit set; extra or missing bytes are an error. The host reads exactly 24 bytes then the stated payload length; any of: short read, top bit clear, length too large for its 2048-byte buffer, tag mismatch, or an inner parse failure produces a 400 response with CSeq 0 and the connection closed. That 400 goes through the same response routine as every other reply, so on an encrypted session it is itself encrypted (with the next host sequence number) and the client must decrypt it to see the error.

### 9. Status codes and errors from Apollo

| Code and text | When |
|---|---|
| 200 OK | Success. |
| 400 BAD REQUEST | Malformed message (including bad protocol token), read exceeded buffer, encrypted tag check failed or non-encrypted message on an encrypted session; ANNOUNCE missing a required attribute or with an unparseable number; ANNOUNCE asks for HEVC (format 1) while HEVC is off on the host; ANNOUNCE asks for AV1 (format 2) while AV1 is off. |
| 403 Forbidden | ANNOUNCE while the host's encryption mode for the client's network is "mandatory" and the announced encryption flags lack either video or audio encryption. |
| 404 NOT FOUND | Unknown method, or SETUP target stream name other than audio, video or control. |
| 500 Internal Server Error | The streaming session failed to start (socket bind failure, etc.). |

Other facts: a response never has a body except DESCRIBE. The host answers only one request per connection and closes. If the client never completes the handshake within the host's ping timeout of the launch (default 10 s), the host drops the pending launch and any further RTSP connection is silently closed. A client that sends an ANNOUNCE twice would start a second session; the reference client does not.

### 10. Minimal flow for a new client

1. Launch over HTTPS with key, key id and core-version 1; read the session URL; encryption on iff scheme is the encrypted one.
2. OPTIONS, DESCRIBE; read the encryption support/requested masks, the codec markers and the surround lines.
3. SETUP audio, video, control; record ports, ping payload (16 characters) and connect data.
4. Send ANNOUNCE with at least the required attributes of section 7, with correct ordering of fields not mattering.
5. PLAY (a formality), then start the UDP/ENet connections described in the other sections.
## Control channel

The control channel is the bidirectional, low-volume side channel of a stream. It carries stream start notifications, keyframe recovery requests, a keepalive, all client input (keyboard, mouse, gamepad, touch, pen, motion), and host-to-client feedback (rumble, LED, adaptive triggers, HDR state, termination). This section describes the channel as Apollo v0.4.6-8 speaks it, which reports itself as application version 7.1.431.-1 (fourth component negative, which is how a client recognises a Sunshine-family host). Everything below assumes a client that sees a version of at least 7.1.431; older generations are summarised in 1.9 only.

Conventions: "LE" and "BE" mean little- and big-endian. All offsets are bytes from the start of the field group named. "Reliable" and "unreliable" refer to ENet packet delivery classes.

### 1.1 Transport

| Item | Value |
|---|---|
| Protocol | ENet (stock ENet 1.3 wire format) over UDP. No datagram checksum, no compression. |
| Host UDP port | Base port plus 10. Default base 47989, so 47999. The host never has to be assumed: the RTSP SETUP reply for the control stream carries the port in its transport header ("server_port=N"); a client should use that, falling back to 47999 only if it cannot parse it. |
| Client UDP port | Ephemeral, chosen by the OS. The client uses its own dedicated UDP socket for ENet, separate from the video and audio sockets. |
| ENet host on the client | One peer slot, 0x30 (48) channels, no bandwidth limits, default MTU. |
| ENet host on the server | Up to 128 peers, channel limit left at the ENet maximum (255), so the 48 channels the client asks for are all granted. |
| Connect timeout (client) | 10 s for the ENet connect handshake. |
| Peer timeout after connect (client) | Timeout limit 2, minimum 10 000 ms, maximum 10 000 ms. This makes ENet declare the peer dead after roughly 10 s of unacknowledged reliable data. |
| Peer timeout (server) | ENet defaults (limit 32, minimum 5 s, maximum 30 s). The host does not tune it. |
| ENet ping interval | ENet default 500 ms on both sides (independent of the application keepalive in 1.6). |
| QoS | The client asks for high-priority DSCP marking on the control socket before connecting. Optional. |

The ENet stack in use is a fork of ENet 1.3. One behavioural difference that matters to implementers: the server-side fork does not reject datagrams whose source address differs from the one the peer connected from; it simply updates the stored peer address from every datagram it accepts (see section 3.2). If you use a stock ENet implementation on the client, the wire format is compatible.

### 1.2 Channels and delivery class

The server accepts messages on any channel and ignores the channel number when dispatching (dispatch is by message type only). Everything the server sends is reliable and on channel 0. The client's channel assignments, which a compatible client should follow so that head-of-line blocking behaves as intended:

| Channel | Use | Delivery class used by reference client |
|---|---|---|
| 0x00 | Generic: start messages, periodic ping, frame FEC status, haptics, and other input not listed below | Reliable (FEC status: unreliable unsequenced) |
| 0x01 | Urgent: IDR frame request, reference frame invalidation, long-term reference ACK | Reliable |
| 0x02 | Keyboard input | Reliable |
| 0x03 | Mouse input (relative, absolute, buttons, scroll) | Reliable |
| 0x04 | Pen input | Reliable for non-batchable events, unreliable (flag value 0) for batchable move/hover events |
| 0x05 | Touch input | Same rule as pen |
| 0x06 | UTF-8 text input | Reliable |
| 0x10 to 0x1F | Gamepad input, one channel per controller index (0x10 plus index) | Reliable for state; unreliable for batchable controller-touch events |
| 0x20 to 0x2F | Controller motion (sensor) input, 0x20 plus controller index | Unreliable for motion samples; reliable for the special all-zero gyro sample |

If the chosen channel is not below the number of channels the peer granted, the reference client falls back to channel 0. The payload layouts of the input messages themselves belong to the input section; on the control channel they all travel under message type 0x0206.

### 1.3 Connect handshake and connect data

1. During RTSP SETUP for the control stream the host's response contains a header carrying a 32-bit decimal "connect data" value (a fresh random number per launch) in addition to the transport header with the port. The client parses it as an unsigned integer; if the header is absent it uses 0.
2. The client creates its ENet host and issues an ENet connect to host:port requesting 0x30 channels, passing the connect data value as the 32-bit ENet connect "data" field.
3. The host's ENet accepts the connect; the server application then looks up which launched session this peer belongs to (3.1). If no matching, unclaimed session exists the host immediately disconnects the peer without a reply message.
4. After ENet reports the connect complete, the client flushes so the connect-verify ACK goes out at once, then applies the 10-second peer timeout from 1.1.
5. The client then sends the two start messages (1.5) and starts its periodic traffic. There is no application-level hello or version exchange beyond what RTSP already negotiated.

For the connect-data match to be used, the client must have advertised the "session id v1" bit (value 0x02) in the client feature flags it sent in the RTSP ANNOUNCE (SDP attribute x-ml-general.featureFlags). The other defined bit there is 0x01 (client will send frame FEC status). A client that omits bit 0x02 is matched by IP address only (3.1).

### 1.4 Message framing

There are three framings; which applies depends on what was negotiated in RTSP ANNOUNCE (SDP attribute x-nv-general.useReliableUdp). A client for 7.1.431+ requests value 13 and the host then requires everything to be encrypted.

Plain ENet message (no encryption; used only when the control-protocol value is not 13):

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| type | 0 | 2 | LE | Message type code (section 1.7) |
| payload | 2 | rest of ENet packet | message specific | No length field; the ENet packet length bounds it |

Inner (plaintext) message used inside the encrypted envelope:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| type | 0 | 2 | LE | Message type code |
| payload length | 2 | 2 | LE | Number of payload bytes that follow |
| payload | 4 | payload length | message specific | |

Encrypted envelope (the only form the host accepts when the control-protocol value is 13; all other message types on the wire are dropped with an error log):

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| envelope type | 0 | 2 | LE | Always 0x0001 |
| length | 2 | 2 | LE | 4 + 16 + length of the ciphertext, i.e. everything after this field |
| sequence number | 4 | 4 | LE | Sender's counter, starts at 0, increments by 1 per message sent, per direction |
| GCM tag | 8 | 16 | n/a | AES-GCM authentication tag |
| ciphertext | 24 | inner message length | n/a | Encrypted inner message (type, payload length, payload) |

The ENet packet length is therefore 24 plus the inner message length. A receiver rejects an envelope whose length field is below 24 (4-byte sequence number + 16-byte tag + 4-byte minimal inner header); the reference client also checks the length field against the real packet size.

### 1.5 Encryption

Applies when the control-protocol value is 13 (all Apollo-compatible clients of 7.1.431 or later).

| Item | Value |
|---|---|
| Cipher | AES-128-GCM, no additional authenticated data, 16-byte tag, no padding. |
| Key | The 16-byte "remote input key" the client generated and sent as the hex query argument rikey on the HTTPS launch (or resume) request. The same key is used for both directions and also seeds the RTSP encryption and (when negotiated) video/audio keys. |
| Nonce length | 12 bytes when the encryption-enabled feature bitmask the client sent in RTSP ANNOUNCE (x-ss-general.encryptionEnabled) includes bit 0x01 (control stream v2), which the client sets whenever the host's DESCRIBE reply advertised that bit in its supported mask. Apollo always advertises it, so a current client always gets 12-byte nonces. |
| Nonce layout (12-byte mode) | Bytes 0 to 3: the sequence number of this message in little-endian. Bytes 4 to 9: zero. Byte 10: 0x43 ("C") for client-to-host messages, 0x48 ("H") for host-to-client messages. Byte 11: 0x43 ("C"). |
| Nonce layout (legacy 16-byte mode, only if bit 0x01 is not enabled) | 16 bytes, all zero except byte 0 which is the low byte of the sequence number. Not expected from current hosts. |
| Placement | Tag first, then ciphertext, directly after the 8-byte envelope header (see 1.4). |
| Plaintext | The inner message of 1.4 (type, payload length, payload), with no padding. |

Behavioural notes verified on the host side:

1. The host does not validate that the received sequence number is monotonic or unseen; it only uses it to build the nonce. There is no replay protection at the application level.
2. The two directions have independent counters. A client must never reuse a sequence number under the same key and direction.
3. A tag failure on the host is treated as fatal: the host stops the whole session. A client must therefore never send a malformed envelope. A bad inner type of 0x0001 (an envelope inside an envelope) is also fatal.
4. A client receiving a bad tag or runt packet may simply discard it (the reference client does).
5. Input messages (type 0x0206) inside the envelope are handed to the input subsystem as the inner payload directly; they are not encrypted a second time. (In the legacy unencrypted mode, input messages carry their own length prefix and a separately chained AES-GCM encryption; this is not used by 7.1.431+ clients and is out of scope here.)

### 1.6 Start sequence, keepalive and disconnect detection

Order after the ENet connect completes (encrypted mode):

1. The client sends message type 0x0302 with a 2-byte all-zero payload, reliable, channel 0. In the encrypted message table the "start A" slot and the "IDR request" slot share an index, so this first message is wire-identical to an IDR frame request. The host handles it as an IDR request (raises its keyframe event). Do not rely on this for anything but a keyframe; the host also forces an IDR at capture start.
2. The client sends "start B": type 0x0307, 1-byte payload of 0x00, reliable, channel 0. The host only logs it.
3. The client starts a loop that, every 100 ms, sends the periodic ping (type 0x0200, below) and, when the host is Sunshine-family, first drains any queued frame FEC status messages.

Periodic ping (type 0x0200):

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| value | 0 | 2 | LE | The number 4 |
| timestamp | 2 | 4 | LE | Zero in the reference client |
| padding | 6 | 2 | n/a | Present because the reference client sends an 8-byte payload; contents are indeterminate and ignored by the host. A new client may send 6 or 8 bytes. |

It is sent reliable on channel 0. Because reliable messages are acknowledged by ENet, the ENet round-trip estimate is refreshed continuously; the reference client reads RTT from there. The host's handler only logs it, but receipt resets the host's inactivity timer.

Timeouts and disconnect detection:

| Where | Mechanism | Value |
|---|---|---|
| Host, first connect | A session that has not seen its control peer connect within the host's ping timeout is stopped. Clock starts when the RTSP ANNOUNCE creates the session. | 10 s (the host's ping-timeout setting; default 10 000 ms, user-configurable) |
| Host, running | Any ENet event delivered to the application (connect, receive, disconnect) pushes the deadline out by the ping timeout. If it expires the session is stopped, with no termination message sent. | 10 s default |
| Host, ENet level | ENet's own retransmit timeout can drop the peer; the host then sees a disconnect event and stops the session. | Defaults in 1.1 |
| Host, client disconnect | An ENet disconnect from the client (what the reference client does on a clean stop, lingering up to 2 s for acknowledgement) stops the session. | immediate |
| Client, ENet level | Retransmit timeout per 1.1 yields a "connection terminated" with a socket error. | about 10 s |
| Client, host termination message | See 1.9. After receiving it the client immediately drops the peer without waiting for an ENet disconnect. | immediate |
| Client, bare ENet disconnect from the host | The reference client first sets aside the disconnect and drains pending received data for 100 ms (to avoid losing a termination message queued just before it), then waits 1 s for the disconnect to be retransmitted; if one arrives or none does, it reports termination with error code -1. | 100 ms + 1 s |
| Client, no video | Not a control-channel mechanism, but the same session-failure path: no video data for 10 s yields error -100; data but no complete frame for 10 s yields -101. | 10 s |

The host does not require any particular message cadence beyond the 10 s ping timeout. ENet's own ping commands are not delivered to the application, so they do not reset the host's inactivity timer. A client must therefore send at least one application-level message within every ping-timeout window (the 100 ms periodic ping is the recommended choice) or the host stops the session. Any message delivered to the host's application layer resets the timer, but only a well-formed encrypted envelope avoids the fatal authentication-failure case.

### 1.7 Message type table (7.1.431+ encrypted control stream)

Every message below is sent inside the encrypted envelope; type codes are LE 16-bit values as they appear in the inner header. Directions are from the client's point of view.

| Type | Direction | Reliability on wire | Name | Host behaviour |
|---|---|---|---|---|
| 0x0001 | both | reliable | Encrypted envelope | Required wrapper for everything else |
| 0x0302 | C to H | reliable, ch 0 or 1 | IDR frame request (also the first "start A") | Raises keyframe request |
| 0x0307 | C to H | reliable, ch 0 | Start B | Logged only |
| 0x0305 | C to H | n/a | Start A (non-encrypted generations only) | Logged only; a 7.1.431+ client does not send it |
| 0x0301 | C to H | reliable, ch 1 | Reference frame invalidation request | Forwards range to encoder; hosts whose encoder lacks the feature produce an IDR instead (see video 10 for what Apollo does) |
| 0x0350 | C to H | reliable, ch 1 | Long-term reference frame acknowledgement | Unhandled by this Apollo build (logged at debug level and ignored) |
| 0x0200 | C to H | reliable, ch 0 | Periodic ping | Logged; resets inactivity timer |
| 0x0201 | C to H | unreliable | Loss stats (pre-ping generations) | Logged only; a 7.1.415+ client does not send it |
| 0x5502 | C to H | unreliable unsequenced, ch 0 | Per-frame FEC status | Unhandled by this Apollo build (the same number is used host to client for RGB LED, see below). A client may omit the ML bit 0x01 and never send it. |
| 0x0206 | C to H | per input type | Input data | Passed to input subsystem; see input section |
| 0x3000 | C to H | reliable | Execute server command (Apollo extension) | See 1.10 |
| 0x3001 | C to H | reliable | Set clipboard (Apollo extension) | Stub, see 1.10 |
| 0x3002 | C to H | reliable | File transfer nonce request (Apollo extension) | Stub, see 1.10 |
| 0x0109 | H to C | reliable, ch 0 | Termination | See 1.9 |
| 0x010b | H to C | reliable, ch 0 | Rumble | See 1.9 |
| 0x010e | H to C | reliable, ch 0 | HDR mode and metadata | See 1.9 |
| 0x5500 | H to C | reliable, ch 0 | Trigger rumble (Sunshine extension) | See 1.9 |
| 0x5501 | H to C | reliable, ch 0 | Motion event enable (Sunshine extension) | See 1.9 |
| 0x5502 | H to C | reliable, ch 0 | Controller RGB LED (Sunshine extension) | See 1.9 |
| 0x5503 | H to C | reliable, ch 0 | Adaptive triggers (Sunshine extension) | See 1.9 |

### 1.8 Payload layouts: client to host

IDR frame request (0x0302): 2 bytes, both zero. Send on channel 1, reliable, whenever the decoder cannot continue (corrupt reference chain, decoder reset, first frame lost). Apollo (video.cpp:1984-1996) hands pending invalidation requests to the encoder first and then services the IDR request, so the next frame is an IDR frame either way and carries type 2, not 5.

Reference frame invalidation request (0x0301), 24 bytes, all LE:

| Field | Offset | Size | Meaning |
|---|---|---|---|
| first frame | 0 | 4 | Index of the first lost frame |
| reserved | 4 | 4 | Zero |
| last frame | 8 | 4 | Index of the last frame in the range, inclusive. solclient sends the newest frame it has received (lost frames lie between first and it); the host stretches it to its own newest frame anyway (video 10), and only needs it not below the first |
| reserved | 12 | 12 | Zero |

The host reads the two frame indices as two 64-bit LE integers at offsets 0 and 8, which is why the reserved fields must be zero (Apollo stream.cpp:965-975, which raises the pair as an event for the encode loop; it reads 16 of the 24 bytes). The frame index is the one in the video packets' frame index field, which Apollo numbers from 1. The reference client aggregates all pending lost ranges into one request and drops the whole queue in favour of an IDR request if more than 20 ranges are pending. It is only used when the host's RTSP DESCRIBE reply advertises reference frame invalidation (SDP attribute x-nv-video[0].refPicInvalidation, set by Apollo only when the selected encoder supports it) and the decoder supports it.

Long-term reference ACK (0x0350), 8 bytes LE: frame index (4), reserved zero (4). Sent for frames that are flagged as long-term reference when invalidation is enabled. Apollo 0.4.6-8 does not handle it; skip it.

Per-frame FEC status (0x5502 client to host): 21 bytes, all fields BE (unlike everything else on this channel). Fields in order: frame index (4), highest received packet sequence number (2), next contiguous sequence number (2), missing packets before the highest received (2), total data packets (2), total parity packets (2), received data packets (2), received parity packets (2), FEC percentage (1), multi-FEC block index (1), multi-FEC block count (1). Apollo 0.4.6-8 does not handle it; skip it.

Loss stats (0x0201, only for versions before 7.1.415): 32 bytes LE: count (4, zero), interval ms (4, 50), constant 1000 (4), last good frame as a 64-bit value (8), three more 32-bit words (0, 0, 0x14). Modern clients use the periodic ping instead.

Input (0x0206): the inner payload is the input packet (input section). Mouse, keyboard, gamepad and other devices each use their own channel (1.2).

### 1.9 Payload layouts: host to client

All fields are LE except the termination code. Inner header is type plus a payload length, so the length field gives the payload size shown in the first column.

Termination (0x0109), payload length 4:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| code | 0 | 4 | BE | Termination code, a Windows-HRESULT-style value |

Apollo itself only ever sends one value: 0x80030023, meaning the server is ending the session normally (app exited, host shutting down, session gracefully stopped, e.g. permission revoked). It is sent reliable on channel 0 and the host disconnects the peer shortly after. A host that goes away because of a ping timeout, encoder failure, or hard error sends no termination message; the client discovers it through ENet timeout or disconnect.

How the reference client interprets codes: 0x80030023 means graceful end if at least one video frame was ever seen, otherwise it is surfaced as an "unexpected early termination" error (-102). 0x800e9403 is a frame conversion error (-104). 0x800e9302 is a protected-content error (-103). Any other value is passed to the application unchanged. Special client-side result codes (not on the wire): 0 graceful, -1 unexpected ENet disconnect, -100 no video traffic, -101 no complete video frame, -102 early termination, -103 protected content, -104 frame conversion. A shorter two-byte LE termination payload (reason 0x0100 meaning intended termination) exists in earlier non-encrypted generations; the client recognises both forms by payload size (a payload of 4 or more bytes means the 4-byte BE form).

Rumble (0x010b), payload length 10:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| filler | 0 | 4 | LE | Constant 0x00C0FFEE; the client skips it |
| controller number | 4 | 2 | LE | Gamepad index as the client assigned it |
| low-frequency motor | 6 | 2 | LE | 0 to 0xFFFF strength of the large (low frequency) motor |
| high-frequency motor | 8 | 2 | LE | 0 to 0xFFFF strength of the small (high frequency) motor |

The reference client coalesces consecutive queued rumble messages for the same controller and applies only the latest.

Trigger rumble (0x5500), payload length 6: controller number (2), left trigger motor (2), right trigger motor (2), all LE, strengths 0 to 0xFFFF. For controllers with impulse-trigger motors.

Motion event enable (0x5501), payload length 5: controller number (2, LE), report rate in Hz (2, LE), motion type (1). Motion type 0x01 is accelerometer and 0x02 is gyroscope. A report rate of 0 means "stop sending motion events for this type". The client answers by sending motion input packets (input section) on the sensor channel for that controller.

RGB LED (0x5502 host to client), payload length 5: controller number (2, LE), red (1), green (1), blue (1).

Adaptive triggers (0x5503), payload length 25:

| Field | Offset | Size | Meaning |
|---|---|---|---|
| controller number | 0 | 2 LE | |
| event flags | 2 | 1 | Bit 0x04: right trigger data present; bit 0x08: left trigger data present |
| left trigger type | 3 | 1 | Effect mode identifier for the left trigger |
| right trigger type | 4 | 1 | Effect mode identifier for the right trigger |
| left effect parameters | 5 | 10 | Opaque DualSense-style effect block for the left trigger |
| right effect parameters | 15 | 10 | Opaque effect block for the right trigger |

The 10-byte blocks are opaque and are applied as given to a DualSense-class controller; their internal layout follows the DualSense output report effect format, which this spec does not define (unverified beyond size).

HDR mode (0x010e), payload length 27:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| enabled | 0 | 1 | n/a | Non-zero when the host display and encode path is in HDR |
| primary red x, y | 1 | 4 | LE 2x u16 | Chromaticity normalised so 50 000 equals 1.0 |
| primary green x, y | 5 | 4 | LE | same |
| primary blue x, y | 9 | 4 | LE | same |
| white point x, y | 13 | 4 | LE | same |
| max display luminance | 17 | 2 | LE | Nits |
| min display luminance | 19 | 2 | LE | In units of 1/10 000 nit |
| max content light level | 21 | 2 | LE | Nits; may be zero if unknown |
| max frame-average light level | 23 | 2 | LE | Nits; may be zero if unknown |
| max full-frame luminance | 25 | 2 | LE | Nits; may be zero if unknown |

The host sends this once when each encode session starts (with enabled set to 0 and zeroed metadata for SDR sessions) and again whenever a new encode session is created, for example after a display reinitialisation. It is held until the control peer exists, then flushed.

Older generations, briefly. Application version 3.x used a TCP control stream on host port 47995 with a 4-byte header (type LE16, length LE16) and types 0x1407 (IDR), 0x1410 (start B), 0x1404 (invalidate), 0x140c (loss stats). Version 4.x used the same TCP framing with types 0x0606, 0x0609, 0x0604, 0x060a. Versions 5 to 7.1.430 used ENet with plain type-only framing and types 0x0305 (start A), 0x0307 (start B), 0x0301 (invalidate), 0x0201 (loss stats), 0x0206 or 0x0207 (input), 0x010b (rumble), 0x0100 (2-byte termination), 0x010e (HDR); in these the IDR request is not a separate message and is synthesised from an invalidation request spanning the last 0x20 frames. Apollo does not need any of this.

### 1.10 Apollo-specific additions

Apollo adds three client-to-host message types in the 0x30xx range. In this host build (v0.4.6-8):

| Type | Payload | Behaviour verified |
|---|---|---|
| 0x3000 Execute server command | First payload byte: index into the list of server commands the host admin has configured | If the session's client has the server-command permission and the index is within range, the host starts the configured command as a detached process. Otherwise it logs and does nothing. No reply is sent. |
| 0x3001 Set clipboard | Format not parsed by the host in this build | The host logs the message and, if the client has the clipboard permission, does nothing further. This is a stub. |
| 0x3002 File transfer nonce request | Format not parsed by the host in this build | Same: logged, permission-checked, no reply. This is a stub. |

The reference moonlight-common-c copy examined does not send any of the three; whether and how a patched client sends them is unverified. A new client should treat 0x3001 and 0x3002 as non-functional against this host.

Stock Sunshine: unverified (no source on this machine). The Sunshine-family extension messages 0x5500 to 0x5503, 0x0350 and the 0x5502 FEC status message are defined by the shared client library; this host handles 0x5500 to 0x5503 as outbound only.

### 1.11 Client implementation checklist

1. Always request control-protocol value 13 and enable control encryption v2; use the launch rikey as the AES-128-GCM key.
2. Set bit 0x02 in the client feature flags so the host matches your ENet connect by connect data rather than IP address.
3. Connect ENet with 0x30 channels and the connect data from RTSP; apply a 10 s timeout.
4. Send 0x0302, then 0x0307, then a periodic ping every 100 ms.
5. Request IDRs on channel 1; use invalidation only if the host advertised it.
6. Honour termination 0x0109 immediately; handle every host message in 1.9 at least by ignoring it safely.
7. Never send an invalid envelope; the host kills the session on an authentication failure.

## Video stream (UDP)

Scope: everything on the video UDP flow after RTSP has finished: the ping that opens it, the datagram layout, FEC, reassembly, loss handling, the in-payload frame header, codec bitstream rules and optional encryption. Codec and encryption negotiation (SDP attributes, the ping payload value, the video port number in the SETUP reply) is in the RTSP section. Loss and IDR requests travel on the control stream; only their triggers are described here.

### 1. Opening the flow (ping / hole punch)

1. The client creates one UDP socket, binds it locally (not connected) and uses this same socket both to send pings and to receive video. The host learns the client's public address and port from the ping's source, so the pings must leave from the receiving socket.
   Host defect (Apollo v0.4.6 source): the host keeps the sender address of the video ping and of the audio ping in one shared slot. If both first pings arrive at nearly the same moment, both flows can be sent to one of the two ports, and the other socket gets nothing for the whole session. Do not send the first video and audio pings at the same instant; our client sends the audio pings half a period after the video pings.
2. Destination: the host address, UDP port taken from the SETUP reply for the video stream. With Apollo the default is 47998 (base port 47989 plus 9); the host may be configured to another base.
3. Ping content, new style (used whenever the SETUP reply carried a 16-character ping payload option): 20 bytes. Bytes 0-15 are the 16 ASCII characters of that option, copied verbatim. Bytes 16-19 are a big-endian 32-bit counter, starting at 1 and incremented per ping.
4. Ping content, legacy (no payload option, or one that is not exactly 16 characters): the 4 ASCII bytes 50 49 4E 47 ("PING").
5. Interval: one ping every 500 ms, for the whole life of the stream, starting before any video is received. Send errors are ignored (the host may not have bound yet).
6. Host behaviour: a 4-byte datagram is matched to the session by source IP address only. A datagram of 20 bytes or more is matched by its first 16 bytes. The host's startup wait accepts a datagram containing the expected 16-byte payload anywhere in it, or the legacy 4-byte ping only if the client did not advertise session-id support in its feature flags. The host then waits up to 10 seconds (default) for the first valid ping; none means the session is torn down. It sends video to the source address and port of that first matching ping. Video is not sent before the first ping.
7. Client timeouts: no datagram at all for 10 seconds terminates the connection; no completed frame within 10 seconds of the first datagram also terminates it. (Our client uses a stricter rule: it stops when no frame has been delivered for 10 seconds while datagrams still arrive.) Confirmed live on Apollo: without audio pings the host ends the whole session, video and control included, about 10 seconds after the encoder starts, so a client must ping the audio port even if it plays no audio. The client polls the socket with a 100 ms timeout. A receive buffer of about 2048 packets is requested (optional tuning).
8. A legacy mechanism for very old (Gen 3) servers, a TCP connection to port 47996, is irrelevant to Apollo.

### 2. Datagram layout (no encryption)

Let P be the negotiated video packet size (the value the client sent in the SDP packet-size attribute; it must be a multiple of 16, the client rounds down; for remote IPv4 streaming the reference client caps it at 1024, for remote IPv6 at 1184). Every video datagram, data or parity, is exactly P + 16 bytes. No short packets are sent; the final data shard of a block is zero padded to full size.

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| RTP first byte | 0 | 1 | - | Always 0x90 (version 2, extension bit set). Client treats bit 0x10 as "4 extension bytes follow". |
| RTP payload type | 1 | 1 | - | Host sends 0. Ignored by client. |
| RTP sequence number | 2 | 2 | big | See section 3. |
| RTP timestamp | 4 | 4 | big | 90 kHz clock, see section 3. |
| RTP SSRC | 8 | 4 | big | Host sends 0. Ignored. |
| RTP extension | 12 | 4 | - | Host sends zeros. Ignored. |
| Stream packet index | 16 | 4 | little | Data packet's RTP sequence number shifted left 8 bits (the client uses the upper 24 bits only). |
| Frame index | 20 | 4 | little | Frame counter, same for all packets of a frame, increments by 1 per frame, first frame is 1 on the client's expectation. |
| Flags | 24 | 1 | - | Bit 0x01 contains picture data, 0x02 last packet of an FEC block (end of frame when also the last block), 0x04 first packet of an FEC block. Host sets 0x01 on every data packet, plus 0x04 on index 0 of each block and 0x02 on the final data packet of each block. No other bits are valid. |
| Extra flags | 25 | 1 | - | Bit 0x01 marks a long-term-reference frame. Apollo sends 0 (no host code sets it). |
| Multi-FEC flags | 26 | 1 | - | Constant 0x10 from the host. |
| Multi-FEC blocks | 27 | 1 | - | Bits 4-5: index of this FEC block within the frame (0-3). Bits 6-7: index of the last block (block count minus 1). Bits 0-3 zero. |
| FEC info | 28 | 4 | little | See section 4. Parity packets use the same layout. |
| Payload | 32 | P - 16 | - | Frame bytes (section 6). |

Sizes: header 32 bytes, payload per packet P - 16, whole datagram P + 16. For servers older than the multi-FEC generation (app version below 7.1.431) the multi-FEC bytes are absent in meaning; the client then treats every frame as one block. Apollo behaves as the multi-FEC generation.

Client minimum accepted datagram: 16 + 16 bytes (plus 32 when encrypted); shorter ones are dropped. Packets whose RTP extension bit is clear would put the video header at offset 12; Apollo never sends that.

### 3. RTP fields as used

- Sequence number: one 16-bit counter for the whole session, starting at 0, wrapping, incremented for every packet including parity packets. Within an FEC block the packets are numbered consecutively, data shards first, then parity shards; the next block continues from the next number. All sequence comparisons must use 16-bit wrap-around ordering.
- Timestamp: identical for all packets of a frame (all blocks), 90 kHz ticks since the host's video thread started, taken from frame capture time (for repeated frames the pacing clock). The client derives a presentation time in microseconds as ticks times 1000 divided by 90. Some Sunshine-family hosts send no useful value; if the first value is 0 the client falls back to receive time relative to the first frame. Treat it as informational.
- SSRC and payload type carry nothing.

### 4. FEC info field (32 bits, little endian)

| Bits | Meaning |
|---|---|
| 31-22 | Number of data shards in this FEC block (K). |
| 21-12 | Shard index of this packet within the block, 0 to K+P-1. Parity shards continue after the data shards. |
| 11-4 | FEC percentage used for this block (0-255). 0 means no parity at all. |
| 3-0 | Unused, zero. |

The client computes the parity count itself as K times percentage, divided by 100, rounded up; the host uses the same rule, but if that count is below the host minimum (set by the client's SDP minimum-FEC-packets attribute) it raises the count to the minimum and writes the percentage as 100 times parity count divided by K, rounded down. The two derivations agree in all practical cases (client sends minimum 2 and default 20 percent); an implementer may prefer to track the parity count seen from the highest sequence number if exotic values are met.

The client locates the block start as the sequence number of any received packet minus its shard index. The block's valid sequence range is start to start + K + P - 1.

### 5. How a frame is split into FEC blocks (host)

1. The host builds the frame bytes: 8-byte frame header followed by the encoded frame (section 6).
2. This byte string is cut into slices of P - 16 bytes, each given 32 bytes of header space in front; the last slice is zero padded. Each result is one data shard of size P + 16.
3. Maximum data shards per block K_max = floor(255 x 100 / (100 + percentage)); the percentage is the host's configured value (default 20, setting range 1-255), giving 212 at 20 percent.
4. Blocks needed = ceil(total bytes / (K_max x (P + 16))). If more than 4 are needed, FEC is turned off for that frame (percentage 0, 4 blocks, no parity, no 255 limit) (confirmed in the host source; at 20 percent that is a frame over about 1.19 MB, 4 x 212 x 1408 bytes). Frames whose block would exceed 1023 packets are broken (index field limit).
5. Block size in bytes = floor(total / blocks), rounded up to a multiple of P + 16; every block except the last gets that size, the last takes the remainder.
6. For each block the host sets stream packet index (block start sequence plus position, shifted by 8), frame index, flags, multi-FEC bytes in the data shards, then computes parity (section 7) over the full P + 16 byte shards while the RTP bytes (offsets 0-15) and FEC info (28-31) are still zero, and only afterwards writes RTP header, sequence number, timestamp, FEC info, frame index and the multi-FEC block byte into every shard (data and parity). Parity shards are therefore the code applied to the data shards' bytes at every position, including the stream-packet-index, frame-index, flag and multi-FEC bytes, so parity datagrams have their own header bytes overwritten only where listed above.
7. Per-block pacing is not part of the wire format (host paces at about 80 percent of 1 Gbit/s in 1 ms groups, batches of up to 64 packets).

### 6. Frame bytes carried in the payload

First data shard of the first block (shard 0, block 0) begins with an 8-byte frame header; it appears once per frame.

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| Header type | 0 | 1 | - | 0x01 = 8-byte header (Apollo always). A client written for other hosts may also see 0x81 with longer headers (24, 41 or 44 bytes by app version); not produced by Apollo. |
| Host processing latency | 1 | 2 | little | Frame processing time in 0.1 ms units; 0 when unknown. Informational. It starts at the desktop present time of the captured image (so it includes the wait until capture, then convert and encode) and ends when the packet is taken for sending (so it excludes FEC, packetising, pacing and the send). The host replaces the capture time by its own frame-cadence grid when within a quarter of a frame interval, so the value can be off by up to 4.2 ms at 60 fps, 2.1 at 120, 1.25 at 200. |
| Frame type | 3 | 1 | - | 1 normal P frame, 2 IDR (key) frame, 4 P frame containing intra-refresh blocks, 5 P frame produced after reference invalidation. A fixed value 104 appears from some Sunshine variants and is a plain frame. Apollo (stream.cpp:1380-1382): 2 when the encoder made an IDR frame, else 5 when the encoder flagged the frame as the first after an invalidation, else 1; it never sends 4 (the choice has these three values only). The flag is set by the first invalidation request that the encoder acts on (nvenc_base.cpp:582, cleared by the next frame it encodes, 551-553, which carries it as its frame type, 548), also when that request then ends as an IDR frame. |
| Last payload length | 4 | 2 | little | Number of used payload bytes in the very last data packet of the frame (including the frame header if the frame is a single packet); equals P - 16 when that packet is full. |
| Unknown | 6 | 2 | - | Zero. |

Then the codec bitstream follows, to the end of the data shards. Real data ends where the last packet's length says; everything after in that packet is zero padding.

- H.264 and HEVC: Annex B byte stream with 3 or 4 byte start codes (00 00 01 or 00 00 00 01). Trailing zero bytes (padding, or from FEC recovery) are tolerated and may be left in place. A frame may start with an access unit delimiter and/or SEI NAL units (client strips them) and some encoders prepend a PPS to P frames (client strips it). Key frames start with VPS, SPS, PPS (HEVC) or SPS, PPS (H.264) followed by the slices; the client finds key frames by parsing: H.264 slice NAL type 5, HEVC slice types 16-21. These parameter sets may have padding bytes between them.
- AV1: not parsed. The bytes after the frame header are the encoder's OBU stream for one frame (size-delimited OBUs as an encoder's packet output; start/temporal-delimiter details unverified). Zero padding is not safe for AV1, so the client truncates the last packet to the stated last payload length (minus the 8-byte header only if the frame is a single packet) and uses the frame type byte (2) to know it is a key frame.
- Parameter sets: for H.264/HEVC key frames the host may patch SPS/VPS bytes before packetising; this is invisible to the client.
- Codec selection comes from RTSP: see the RTSP section.

### 7. Reed-Solomon scheme (exact)

The host and the client library both use the same small library (nanors), a systematic erasure code. Interoperable details:

1. Field: GF(2^8) with reducing polynomial x^8 + x^4 + x^3 + x^2 + 1 (0x11D, decimal 285); generator element 2; addition is XOR; multiplication is polynomial multiplication reduced by 0x11D; inverse of x is the unique y with x times y = 1 (examples: inv(1)=0x01, inv(2)=0x8E, inv(3)=0xF4).
2. Shards: K data shards numbered 0 to K-1 in packet order, then P parity shards. All shards have the same length B = P_size + 16 (the entire datagram from the first RTP byte, before encryption). K + P must be at most 255, K and P at least 1.
3. Code matrix: parity shard j (0 to P-1) is, byte by byte, the field sum of coefficient times data shard i over all i, with coefficient = inverse of ((P + i) XOR j). This is a Cauchy matrix; the first parity row is therefore not a plain XOR (for P=1 the coefficients are 0x01, 0x8E, 0xF4, ... for i = 0, 1, 2, ...). For K=2, P=2 the matrix is row 0: 0x8E, 0xF4; row 1: 0xF4, 0x8E. The matrix depends on P and the position i, not on K. It is not a Vandermonde matrix and not the zfec/Backblaze matrix.
4. Any K of the K + P shards reconstruct the data (every square submatrix of a Cauchy matrix is invertible). Any standard Gaussian elimination over the field gives identical results; the library's internal pairing of missing shards to parity rows does not affect the output.
5. Decoding must treat the full B bytes of every received shard as data, including the RTP header bytes (0-15) and FEC info (28-31). Because the host computed parity with those positions zero but then filled them in, bytes at those positions in a recovered shard are garbage and must be regenerated: the client sets RTP first byte, timestamp and SSRC from any received packet of the block, sequence number from block start plus index, frame index from the current frame, and the multi-FEC block bytes from the known block numbers. All other bytes (stream packet index, flags, extra flags, multi-FEC flags, payload) recover correctly. Received shorter than B (should not happen) are zero padded before decoding.
6. Only data shards are reconstructed; parity is discarded after use.
7. Sanity check after recovery (client does this): shard 0 must have the first-packet flag, the last data shard must have the last-packet flag, interior shards must have the picture-data flag, and no flag outside the three defined bits may be set; otherwise discard the recovered shard.

### 8. Client reassembly and loss handling

1. Discard a datagram whose sequence is before the next expected sequence of the current block, whose frame index is before the current frame (32-bit wrap order), or whose block number is below the current block of the current frame.
2. A packet that belongs to a different frame or block than the one being assembled starts a new block: any unfinished previous block is abandoned. State set from the first packet: block start (sequence minus shard index), K, percentage, P, valid sequence range, block index and count.
3. Packets above the block's valid range are dropped; duplicates (same sequence) are dropped. The client tracks the highest sequence seen, the count of holes behind it, and counts of received data and parity.
4. The block is complete when the number of received distinct shards reaches K. If all K data shards are present, no decoding is done. Otherwise the missing data shards are rebuilt (section 7) and inserted. Parity shards are then dropped, data shards are put in sequence order. Blocks of a frame are held until the final block of the frame is complete, then the whole frame is handed to the depacketizer in order and the frame counter advances.
5. Early loss prediction: when fewer than K shards have arrived but the number of holes behind the highest received sequence already exceeds P, and no out-of-order delivery has been seen recently from this host (cooldown 5 minutes after any reordering or a wrong prediction), the client declares the frame lost immediately instead of waiting for the next frame.
6. A frame that never completes is declared lost when a packet of a later frame (or a later block with a skipped block) arrives. If whole frames were skipped, the frame before the new one is declared lost. For a block lost inside a multi-block frame the rest of that frame is discarded.
7. Depacketizer integrity checks per completed packet: stream packet index (24 bit) must not go backwards, and any packet without the first-packet flag must have index exactly one after the previous one; failure marks the frame corrupt. A frame starts at a packet with the first-packet flag in block 0 and ends at the packet with the last-packet flag in the final block. Frame index jumps mean dropped frames.
8. Recovery choice: after a loss the client needs either an IDR frame or, if the client decoder and the host (RTSP DESCRIBE advertises the reference-picture-invalidation feature) both support it, reference frame invalidation, which is only allowed after one IDR frame has been decoded successfully. With invalidation the client sends a control message with the range of lost frames (from the first frame after the last fully delivered one to the lost frame; several are merged) and discards frames until the host sends frame type 5, 2 or 4. Otherwise it waits for an IDR frame: it first waits for the next fully received frame (to avoid requesting during congestion) and then asks for an IDR frame over the control stream. Further triggers for an IDR request: 120 consecutive dropped frames; a full decode queue (15 frames); decoder failure; and the very first frame, which must be an IDR frame (the host starts the stream with an IDR frame by itself). Message formats are in the control section.
9. Sunshine-family extras: after an actual recovery or unrecoverable frame the client may send a per-frame FEC status message on the control stream (counts, percentage, block info; big endian). Apollo has no handler for it (type 0x5502 is used by the host for something else); do not rely on it. Frames flagged long-term-reference would be acknowledged on the control stream (type 0x0350); Apollo never sets that flag.

### 9. Encryption (optional)

Active only if both sides enabled the video bit (value 0x02) of the encryption-enabled attribute in the SDP (see the RTSP section; the host advertises support unless encryption is configured off for that address and requires it when configured mandatory).

1. Each datagram on the wire is: 12-byte IV, then a 4-byte little-endian frame index (plaintext), then a 16-byte authentication tag, then the ciphertext. Ciphertext is the entire unencrypted datagram (P + 16 bytes, from RTP first byte), same length. The prefix is 32 bytes, a multiple of 16.
2. Cipher: AES-128 in GCM mode, 128-bit tag, no additional authenticated data (the plaintext frame index is not authenticated). Key: the 16-byte session key delivered at launch (the same remote-input key that protects the control stream). The client uses the IV from each packet.
3. IV (host): bytes 0-7 a 64-bit little-endian counter starting at 0, incremented once per datagram sent (all data and parity packets across the session); bytes 8-10 zero; byte 11 is ASCII 'V' (0x56). The receiver does not rebuild it; it uses the 12 bytes carried in the packet.
4. Order of operations on the host: FEC parity is computed on plaintext shards, each shard is then encrypted. On the client, decrypt first, then process as in section 8. A tag mismatch means drop the packet. The client may drop a datagram before decryption if its plaintext frame index is nonzero and lower than the current frame.
5. Size adjustment: when video encryption is on, the client subtracts 32 from the packet size it announces, so total UDP payload stays P + 16 + 32 where P is the announced value. Receivers size buffers as announced size + 16 + 32.

### 10. Differences and caveats

- Host flags and block fields are set per block, so first/last flags appear inside the stream once per FEC block; only the first block's first packet starts a frame and only the final block's last packet ends it.
- What the host does with client feedback (read in the public source of stock Sunshine, master branch, not in Apollo's; the control handlers and the encode loop were read through a summary, the NVENC part and the DESCRIBE part directly. Treat as likely for Apollo, unverified):
  - Nothing a client sends changes the FEC percentage, the bitrate or the number of packets during a session. The percentage is the host's setting; the only client input is the minimum parity count from the ANNOUNCE, applied per frame (section 4). Loss statistics and the periodic ping are only logged; a per-frame statistics type is listed as unused and has no handler (for the per-frame FEC status message on Apollo see control 1.7).
  - An IDR request only raises a flag that the encode loop takes once per frame; no rate limit was seen (the end of that file was not read).
  - An invalidation request passes its first and last frame to the encoder. Only the direct NVENC encoder on Windows can invalidate; every other encoder answers with an IDR frame (video.cpp:369-372). NVENC refuses, and the host then sends an IDR frame, when the range (stretched to the newest encoded frame) is as long as the number of reference frames it keeps or longer. That number is the client's maxNumReferenceFrames when above 0, else 5 (H.264, HEVC) or 8 (AV1). So a client that announces 1 can never get an invalidation: each one becomes an IDR frame. A range inside the one invalidated last is accepted without doing anything.
  - Verified in Apollo's source (v0.4.6 tree): the stretch, the limit and the refusal are nvenc_base.cpp:571-600 (`last_frame = last_encoded_frame_index`; `last - first + 1 >= ref_frames_in_dpb` gives an IDR frame; a request with last below first too), the limit's source is nvenc_base.cpp:265-277, a refused request sets the IDR flag (video.cpp:407-415). Two consequences for a client: (1) the stretch includes every frame the host encoded while the request travelled, so on a path with a round trip of about 4 frames or more (about 65 ms at 60 fps) a request for even one lost frame is refused and answered with an IDR frame, whatever the client asks for; (2) a request whose range lies inside the last stretched range returns success before the marker flag is set (nvenc_base.cpp:576-580, flag at 582), so NO frame of type 5 ever follows it: a client must not wait for one longer than a bound. solclient waits 30 discarded frames, then asks for an IDR frame. The client's own range check is last minus first below the buffer size minus one, so a request covers up to 3 lost frames (frames first to last, last itself having been received); solclient never uses it for AV1 for now (what an AV1 decoder's reference slots hold after discarded frames is unverified) and only when the user asks (`--rfi`).
  - How the recovery frame is recognised: the first frame the host encodes after it took the request has type 5 (or type 2 when it refused). Frames the host encoded before that, still in flight, have type 1 and may reference the lost frames: discard them. A frame lost or unusable between the request and the answer may have been the answer, and nothing in a later type 1 frame says so; solclient then falls back to an IDR request. SPEC 8.8's "discard until 5, 2 or 4" matches; Apollo never sends 4.
  - The DESCRIBE reply advertises reference-picture invalidation when the encoder probe found it, whatever the codec.
- The client's SDP FEC percentage request (20, or 5 for 4K) is not used by Apollo as far as seen: the host's own setting controls the percentage. Unverified whether any other SDP attribute changes it.
- Sunshine: unverified for everything not listed above (upstream sources are not on this machine); the extension fields (frame processing latency, last payload length, FEC status, long-term-reference ack) are described from the client's and Apollo's code only.
## Audio stream

Audio is a one-way UDP stream from host to client carrying Opus frames in RTP-style packets, protected by a fixed 4+2 Reed-Solomon scheme and optionally AES-CBC encrypted. The client sends only tiny keepalive/"ping" datagrams to the host. Everything is negotiated beforehand through the launch request and the RTSP exchange (see the RTSP and launch sections); this section covers what must be done on the wire.

### 1. Port and socket

| Item | Value |
|---|---|
| Transport | UDP, host to client for media; client to host for pings |
| Host port | Base port + 11. With the default base port 47989 that is 48000. The base port is configurable on the host, so never hard-code it. |
| Where the client learns the port | The `server_port=` value in the Transport header of the RTSP SETUP reply for the audio stream. If that value cannot be parsed, fall back to 48000. |
| Client socket | One UDP socket, used both to send pings and to receive audio. The host replies to whatever source address/port the ping came from, so the receive socket and ping socket must be the same socket (same local port). |

The client must create the socket and start pinging as soon as the audio port is known, which is during the RTSP handshake, before PLAY. Some hosts do not answer PLAY until the first audio ping has arrived. Apollo's host thread waits for the first ping for up to the ping timeout (default 10 s) and tears the session down if none arrives.

### 2. Client ping packets

The host needs a ping to learn the client's address and port. Two formats exist.

1. Current format (host sent a ping payload). The RTSP SETUP reply for the audio (and video) stream carries an `X-SS-Ping-Payload` header whose value is exactly 16 ASCII characters (Apollo: lower/upper hex of 8 random bytes). The client's ping datagram is 20 bytes: the 16 payload characters verbatim (as ASCII, not decoded) followed by a 4-byte big-endian counter. The counter is 1 for the first ping and increases by 1 per ping.
2. Legacy format (header absent or not exactly 16 characters). The ping is the 4 ASCII bytes `50 49 4E 47` ("PING"), no counter.

| Offset | Size | Endianness | Meaning (current format) |
|---|---|---|---|
| 0 | 16 | n/a | Ping payload string from the RTSP header |
| 16 | 4 | big | Ping counter, starting at 1 |

Interval: one ping every 500 ms, sent continuously for the lifetime of the stream (not only until the first audio arrives). Ignore send errors; errors surface on the receive side.

Host matching rules (Apollo):
- If the client announced the "session id" capability (bit 0x02 of the client feature flags attribute sent in the RTSP ANNOUNCE; the reference client sends 0x03 meaning FEC-status + session-id), the host matches a ping only by the 16-byte payload, searching for it anywhere in the datagram. A bare "PING" is then ignored.
- If the client did not announce that capability, the host also accepts the 4-byte legacy ping and matches by source IP address.
- The host records the datagram's source address/port as the audio destination.

### 3. RTP header and payload types

Every audio datagram begins with a 12-byte RTP-style header. All multi-byte fields are big-endian.

| Field | Offset | Size | Value / meaning |
|---|---|---|---|
| Version/flags byte | 0 | 1 | Always 0x80 (RTP version 2, no padding/extension/CSRC/marker) |
| Payload type | 1 | 1 | 0x61 (97) for an Opus data packet; 0x7F (127) for a Reed-Solomon parity (FEC) packet |
| Sequence number | 2 | 2 | 16-bit, increments by 1 per data packet. Starts at 0 for the first packet of a session on Apollo. Wraps at 65535. |
| Timestamp | 4 | 4 | Milliseconds, not RTP clock ticks: starts at 0 and advances by the packet duration (5 or 10) per data packet |
| SSRC | 8 | 4 | Always 0 |

Data packet: 12-byte header, then the Opus payload (or its ciphertext, see section 7). FEC packet: 12-byte header, then a 12-byte FEC header (section 5), then the parity bytes. FEC packets have timestamp 0 and SSRC 0 in their RTP header.

Maximum datagram size the reference client accepts is 1400 bytes; datagrams shorter than 12 bytes are discarded. A payload type other than 0x61/0x7F is an error to be ignored.

### 4. Opus configuration

| Parameter | Value |
|---|---|
| Sample rate | 48000 Hz always |
| Packet duration | 5 ms (240 samples/channel) or 10 ms (480). Chosen by the client in the RTSP ANNOUNCE. |
| Encoder mode | Restricted low-delay application, constant bitrate (VBR off), floating-point input on the host. One Opus multistream packet per UDP data packet. |
| Decoder | Standard Opus multistream decoder created from the parameters below; call it with an empty input to get packet-loss concealment for a lost frame |

Packet duration selection (client policy, sent as the packet-duration attribute in ANNOUNCE; Apollo defaults to 5 if absent and uses it both for the Opus frame size and the timestamp increment):
1. High-quality surround enabled: 5.
2. Otherwise 10 if the decoder is slow, or if the client supports arbitrary durations and the configured video bitrate is under 5000 kbps; else 5.
3. Legacy hosts (app version major below 7): 5 and no attribute sent.

Stream layouts. The host advertises layouts in the RTSP DESCRIBE reply as repeated lines of the form `a=fmtp:97 surround-params=` followed by digits: channel count, stream count, coupled-stream count, then one digit per channel giving the Opus mapping entry. All fields are single decimal digits. Stereo has no entry in clients' parsing (it is fixed).

| Mode | Channels | Streams | Coupled | Mapping | Host Opus bitrate (total) |
|---|---|---|---|---|---|
| Stereo, normal | 2 | 1 | 1 | 0,1 | 96 kbps |
| Stereo, high quality | 2 | 1 | 1 | 0,1 | 512 kbps |
| 5.1, normal | 6 | 4 | 2 | 0,1,2,3,4,5 | 256 kbps |
| 5.1, high quality | 6 | 6 | 0 | 0,1,2,3,4,5 | 1536 kbps |
| 7.1, normal | 8 | 5 | 3 | 0,1,2,3,4,5,6,7 | 450 kbps |
| 7.1, high quality | 8 | 8 | 0 | 0,1,2,3,4,5,6,7 | 2048 kbps |

Output channel order produced by the host's capture and encoder: front-left, front-right, centre, LFE, back-left, back-right, then (7.1 only) side-left, side-right. The 8-bit channel mask sent in ANNOUNCE is 0x03 (stereo), 0x3F (5.1), 0x63F (7.1).

What the Apollo host actually advertises in DESCRIBE (the rotated normal-quality mapping): stereo twice, as 21101 (normal and HQ identical); 5.1 normal as 642 followed by 012453; 5.1 HQ as 660 followed by 012345; 7.1 normal as 853 followed by 01245367; 7.1 HQ as 880 followed by 01234567. The normal 5.1/7.1 entries are deliberately rotated to imitate GFE's quirk: GFE's normal-quality mapping lists the LFE channel last, so Moonlight clients apply a compensating swap (the reference client moves the last mapping entry to position 3 and shifts positions 3 onward up by one) to normal-quality 5.1 and 7.1 only. For 5.1 this yields the identity mapping above. For 7.1 the host rotates only positions 3 to 5 while the client swap moves position 7, so the reference client ends up with 0,1,2,7,4,5,3,6, which does NOT match the host encoder's identity mapping (unverified in practice: possibly a real Apollo bug that mis-places 7.1 channels in normal quality). A new client that only talks to Apollo can sidestep this by using the identity mapping from the table for every mode, and ignoring the advertised normal-quality digits. If the user supplies custom surround parameters (launch argument), the host advertises that string twice before all others and uses it for encoding regardless of quality; the same compensating swap would then wrongly be applied by the reference client to it (unverified).

High-quality modes. For surround (more than 2 channels) the client asks for high quality when all hold: the configured video bitrate is at least 15000 kbps, the DESCRIBE reply contained a second surround-params entry for the chosen channel count (host support), and the decoder is not flagged slow. It sends the surround quality attribute as 1, otherwise 0. For stereo the host ignores that attribute: high quality is decided by the Host header of the RTSP request: if its value contains "0.0.0.0" the host uses normal quality; any other value gives 512 kbps stereo. The reference client sends 0.0.0.0 unless the same bitrate/slow-decoder test passes (and, for remote streaming of more than 2 channels, always 0.0.0.0). In HQ surround modes the stream count equals the channel count with no coupled streams, so the decoder must be built with zero coupled streams.

### 5. Forward error correction

Fixed scheme, never varied: 4 data shards plus 2 parity shards per block, systematic Reed-Solomon over GF(2^8).

1. A block is 4 consecutive data packets. Block base sequence numbers are exact multiples of 4 (0, 4, 8, ...). Blocks therefore align to the absolute 16-bit sequence number, not to when the client joined. (Hosts older than GFE 3.19 and some Sunshine builds violate this; see section 8.)
2. After the 4th data packet of a block is sent, the host immediately sends 2 FEC packets, so the on-wire order per block is data, data, data, data, parity 0, parity 1.
3. FEC packets carry cosmetic RTP sequence numbers (last data number + 1 and + 2) but do not consume data sequence numbers: the next block's first data packet is simply the next data number. Use only data packets' sequence numbers for ordering; the FEC header's base sequence identifies the block.
4. Shard content: the bytes after the RTP header of each data packet (the Opus payload, or the ciphertext when encrypted; encryption happens before FEC). Parity is computed over those bytes, so FEC packets protect the ciphertext. All shards in a block must have the same length (the host encodes using the length of the 4th packet; Opus constant-bitrate output and AES padding make lengths constant in practice).
5. Parity matrix: the 2 by 4 parity part of the generator matrix is the fixed set of bytes (row-major) 0x77 0x40 0x38 0x0E, 0xC7 0xA7 0x0D 0x6C. A client's own Reed-Solomon library will generally not produce this by default; it must be overridden with these constants. Both sides say the bytes were taken from a matrix generated by OpenFEC; they are not what the video code's construction (section 7 of the video part) gives for 4 data and 2 parity shards. The field arithmetic is the same as for video: GF(2^8) with reducing polynomial 0x11D (both sides use the same Reed-Solomon library as for video, with only the parity rows replaced).
6. Recovery: with any 4 of the 6 shards of a block, the missing data shards are reconstructed. Shard order for decoding is data 0..3 then parity 0..1.

FEC packet header (12 bytes, immediately after the RTP header):

| Offset | Size | Endianness | Meaning |
|---|---|---|---|
| 0 | 1 | n/a | Parity shard index, 0 or 1. Values of 2 or more are invalid. |
| 1 | 1 | n/a | Payload type of the protected packets: always 0x61 (97) |
| 2 | 2 | big | Base sequence number of the block (multiple of 4) |
| 4 | 4 | big | Base timestamp: timestamp of the block's first data packet |
| 8 | 4 | big | SSRC of the protected packets: 0 |

The remainder of the datagram after this header is the parity shard.

Reconstructing the RTP header of a recovered data packet: version byte 0x80, payload type from the FEC header's payload-type byte, sequence number = base + shard index, timestamp = base timestamp + shard index times packet duration, SSRC from the FEC header. For a data packet that arrives normally, a synthesized FEC header for its block is: base sequence = sequence rounded down to a multiple of 4; base timestamp = packet timestamp minus (offset in block times packet duration); payload type and SSRC copied from the packet.

### 6. Receive-side ordering, jitter and loss handling

The reference client's behaviour (a client may be simpler but should keep the same observable guarantees):

1. Startup drop: audio may already be queued on the host before the client is ready. Discard the first 500 / packet-duration data packets (100 at 5 ms, 50 at 10 ms) after the first packet arrives, counting data packets only; stop dropping early if a receive timeout shows nothing is queued.
2. Synchronisation: ignore everything until the first packet seen, then begin at the start of the next whole block (base + 4) so the first block is complete.
3. In-order data packets are handed to the decoder immediately without waiting for parity. Out-of-order or missing ones are held in the block.
4. When a block gains enough shards (4 of 6), recover and release data packets in order.
5. Give up on a block when a later block exists and the head block is still incomplete: immediately if no out-of-order packet has ever been seen from this host, otherwise after roughly 10 ms in the block's queue (the reference code adds the packet duration times 4, in mismatched units, to a 10 ms constant, so effectively about 10 ms). Give-up releases whatever data shards exist, and for each shard that is lost emits an empty placeholder: the decoder is called with no data and length zero to produce loss concealment.
6. If the next expected packet precedes the oldest queued block, a whole block was lost: jump ahead to that block.
7. Duplicates and packets belonging to blocks already completed are dropped.
8. Keep at most about 4 cached free block buffers and a decode queue of 30 packets; on overflow the reference client flushes the queue.
9. Receive polling timeout is 100 ms; a socket error is fatal and terminates the stream.
10. Silence sends nothing. Confirmed live on Apollo 0.4.6: while nothing plays on the host (the virtual sound device it streams from is idle) the host sends no audio datagram at all, not even silent Opus packets: two 4 s sessions with a silent desktop delivered zero datagrams. Datagrams start at once when something plays (a quiet looping tone gave a continuous stream from sequence number 0, 200 data packets a second, 6 datagrams per 20 ms block). A client must therefore not treat audio silence as a dead stream; the video stream is what shows that the session is alive.

### 7. Encryption

Audio encryption is optional and negotiated, not always on.

Enabled when any of the following (Apollo reads both signals and ORs them):
- The ANNOUNCE legacy general feature flags attribute (x-nv-general.featureFlags) has bit 0x20 set (legacy way; reference client sets it when the app wants audio encryption).
- The Sunshine-style encryption-enabled attribute in ANNOUNCE has bit 0x04 set.
The host advertises support (bit 0x04, always on in Apollo) and a "requested" mask in the DESCRIBE reply; it requests audio encryption (and video) only when its encryption mode for that client address is mandatory, and rejects the ANNOUNCE with 403 if mandatory but audio and video encryption were not both enabled. A client that does not opt in but sees the host request must enable it anyway.

Parameters:

| Item | Value |
|---|---|
| Cipher | AES-128 in CBC mode |
| Key | The 16-byte `rikey` supplied by the client in the launch request (hex-encoded there), the same key used by the control stream and input |
| IV | 16 bytes: the first 4 bytes are a big-endian 32-bit integer equal to (rikeyid + RTP sequence number of this data packet), computed modulo 2^32; the other 12 bytes are zero. rikeyid is the launch request's key-id integer. The sequence number used is the 16-bit RTP value of this packet (no extended counter across wraps; it simply wraps, the sum taken as 32-bit). |
| Padding | PKCS#7 (always adds 1 to 16 bytes): ciphertext length is the plaintext length rounded up to the next multiple of 16, with a full extra 16-byte block when the plaintext is already a multiple of 16 |
| Scope | Only the Opus payload after the RTP header. The RTP header is in the clear. Each packet is encrypted independently with its own IV (CBC state is reset per packet). |
| FEC | Computed over ciphertext; FEC packets are not separately encrypted. |

Decrypt after FEC recovery and reordering. A decrypt failure should drop that frame. With a 1400-byte datagram cap, ciphertext can be up to 1388 bytes; buffers should allow the padded size.

### 8. Version and host differences

- Hosts older than GFE 3.19 (app version below 7.1.415) send data/FEC the client cannot handle (blocks not aligned to multiples of 4, variable shard sizes). The reference client then disables its FEC queue and feeds data packets straight to the decoder, ignoring parity packets. A new client targeting only Apollo can omit this.
- If, with any host, a FEC header base is not a multiple of 4 or a block's shard size differs between packets, the reference client likewise falls back permanently to pass-through. The Sunshine-side behaviour here is "Sunshine: unverified"; Apollo's code keeps shard sizes equal in practice.
- The Opus first byte (TOC) should be constant for a stream on GFE; Sunshine/Apollo can change it for surround, so do not assert that.
- Legacy hosts (major version below 7) send no packet-duration or quality attributes; assume 5 ms.
- Confirmed live on Apollo 0.4.6 with a stereo session (Host header with the real address, so high quality): every datagram of the sections above matches byte for byte, the parity matrix of section 5.5 included (a data packet rebuilt from the host's parity equals the one received, for every pattern of 1 and 2 lost data packets, encrypted and not), as do the IV and the PKCS#7 padding of section 7 (decrypted packets decode as Opus). An Opus packet is 320 bytes (512 kbit/s at 5 ms); encrypted it is 336 (320 plus a whole padding block); a parity datagram is 12 + 12 + the shard length. FEC packets carry RTP sequence numbers base + 4 and base + 5, timestamp 0, and the FEC header holds index, 0x61, base, base timestamp (milliseconds) and 0. Encryption was switched on by the ANNOUNCE attributes of section 7 (feature flags 0xA7 and encryptionEnabled 5) and off by leaving them out (0x87 and 1); the host took both.

### 9. How the surround configuration is requested (pointers)

- Launch request (HTTP): `surroundAudioInfo` = (channel mask shifted left 16 bits) OR channel count; defaults to 196610 (stereo). Optional `surroundParams` carries custom layout digits (channel count, streams, coupled, mapping), valid only for 6 or 8 channels with streams + coupled equal to the channel count and every mapping digit below the channel count; otherwise ignored. Also supplies `rikey` and `rikeyid`.
- RTSP DESCRIBE: host replies with the layouts (section 4), supported/requested encryption masks, and feature flags.
- RTSP SETUP (audio stream): host replies with the port and ping payload (sections 1-2).
- RTSP ANNOUNCE: client sends channel count, channel mask, a surround-enable flag (1 if more than 2 channels), the quality attribute, the packet-duration attribute, and the encryption attributes (section 7). The audio configuration constants are: stereo = 2 channels mask 0x3; 5.1 = 6 channels mask 0x3F; 7.1 = 8 channels mask 0x63F. Exact attribute spellings are covered in the RTSP section.
## Input

### 1. Transport

1. Input travels host-bound only, inside the control stream (the reliable-UDP session the client opens to the control port). It is not a separate socket for modern clients. (Very old servers, protocol generation 4 and below, used a separate TCP socket on port 35043; Apollo does not, ignore.)
2. Each input event is one control message whose control type is 0x0206 (little-endian 16-bit). The message payload is exactly one input packet as described in section 2. (A client that negotiates the older non-fully-encrypted control mode, app version below 7.1.431, would instead wrap each input packet in its own AES envelope with a length prefix; in the fully encrypted mode the host strips the 4-byte inner header and hands the rest to the input handler as is, so no length prefix and no second encryption are expected. A new client need not implement the legacy wrapper. The host still contains code for it.)
3. The control message is then wrapped in the standard encrypted control envelope shared by every control message (AES-GCM, key = the session's remote-input key from launch, 12-byte IV (when the host-enabled encryption flags include the control-v2 bit, which Apollo requests and sets for current clients; otherwise a 16-byte IV whose first byte is the low byte of the sequence number) built from the little-endian 32-bit sequence number with bytes 10 and 11 set to the ASCII letters "C" and "C" for client-originated). Envelope layout, sequence handling and tag placement are specified in the control-stream section; input adds nothing special. The inner plaintext is: control type (2 bytes LE), payload length (2 bytes LE), then the input packet.
4. Reliability and channels. The enet connection has 0x30 channels. A Sunshine-family host lets the client choose the channel per message; the client uses channel numbers purely as ordering lanes:

| Channel | Use |
|---|---|
| 0x00 | generic (haptics-enable message) |
| 0x02 | keyboard key down/up |
| 0x03 | mouse move, buttons, scroll (vertical and horizontal) |
| 0x04 | pen |
| 0x05 | touch |
| 0x06 | UTF-8 text |
| 0x10 + n | everything for controller n (state, arrival, controller touch, battery), n in 0..15 |
| 0x20 + n | motion (gyro/accel) for controller n |

   The host's input handler does not look at the channel; any channel works. A GFE-style host (not Apollo) would only be sent channel 0 and reliable delivery. Delivery flag: everything is sent reliable except (a) touch events of type hover or move, (b) pen hover/move events when the pen button state did not change since the previous pen event, (c) controller touch hover/move, (d) motion events, which are sent unreliable unless it is a gyro event with all three values exactly zero (sent reliable so a "gyro stopped" state is not lost). Unreliable here means enet packet flags of zero (no reliable flag); the host treats a lost packet as simply a missed sample.
5. The host keeps its own ordered queue per session and processes it on a worker pool, so ordering between different event types is the arrival order, not channel order. Do not rely on cross-channel ordering for key/text interleaving (see UTF-8 text).

### 2. Common input packet header

Every input packet begins with this 8-byte header:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| size | 0 | 4 | BIG-endian | Number of bytes that follow this field (that is, total packet length minus 4). Includes the type field. |
| type | 4 | 4 | little-endian | Packet type code (table below). |

The host does not enforce the size field for fixed-size packets (it dispatches on type and reads fixed offsets); only text uses it. Send exact sizes anyway. The client sizes its internal buffer at 128 bytes; all fixed packets are well below that.

Everything after the header is little-endian unless a table says big-endian. Mixed endianness is real and deliberate: the size field and the "original NVIDIA" fields (relative mouse deltas, absolute mouse coordinates and reference size, vertical scroll amount, the Sunshine horizontal-scroll amount, mouse button code) are big-endian, while keyboard, controller, and all Sunshine-extension packets are little-endian. Floats are IEEE-754 single precision, little-endian.

Packet type codes accepted by Apollo (all values hex, applied to the 32-bit LE type field):

| Type | Message | Origin |
|---|---|---|
| 0x00000003 | key down | GFE |
| 0x00000004 | key up | GFE |
| 0x00000005 | absolute mouse position | GFE |
| 0x00000007 | relative mouse move | GFE (generation-5-and-later value) |
| 0x00000008 | mouse button down | GFE |
| 0x00000009 | mouse button up | GFE |
| 0x0000000A | vertical scroll | GFE |
| 0x0000000C | multi-controller state | GFE |
| 0x00000017 | UTF-8 text | GFE |
| 0x55000001 | horizontal scroll | Sunshine |
| 0x55000002 | touch | Sunshine |
| 0x55000003 | pen | Sunshine |
| 0x55000004 | controller arrival | Sunshine |
| 0x55000005 | controller touch | Sunshine |
| 0x55000006 | controller motion | Sunshine |
| 0x55000007 | controller battery | Sunshine |

Only these values are processed. Older-generation alternates that appear in the client source (relative mouse 0x06, button codes 0x07/0x08 shifted down by one, scroll 0x09, multi-controller 0x0D, single legacy controller 0x0A) are for generation 3 and 4 servers and must not be sent to Apollo. In particular, the haptics-enable packet (type 0x0000000D, 2-byte payload value 1, sent once at stream start on channel 0) shares its code with an obsolete multi-controller code; Apollo has no handler for it and drops it silently. A new client may skip it; Apollo sends rumble regardless once a controller exists (unverified whether upstream Sunshine requires it).

Permissions: if the paired client has fewer than all input permissions, the host drops packets by category: controller packets (multi-controller, arrival, controller touch, motion, battery) need the controller permission; mouse move, buttons, vertical and horizontal scroll need mouse permission; key and text need keyboard permission; touch and pen each need their own permission. Unknown types from a client with partial permissions are dropped. A client with no input permission has all input dropped. There is no error reply.

### 3. Mouse

Relative mouse move (type 0x00000007), payload 4 bytes:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| delta X | 8 | 2 | big, signed | pixels to move right (negative = left) |
| delta Y | 10 | 2 | big, signed | pixels to move down (negative = up) |

Total packet 12 bytes, size field = 8. Deltas are raw device counts applied as relative Windows mouse motion on the host (subject to the host's own pointer settings). The client accumulates deltas and splits any accumulated value outside the 16-bit range into several packets.

Absolute mouse position (type 0x00000005), size field = 14, total 18 bytes:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| x | 8 | 2 | big, signed | position in the client's reference space |
| y | 10 | 2 | big, signed | position in the client's reference space |
| unused | 12 | 2 | - | send zero |
| reference width | 14 | 2 | big, signed | width of the client's reference space |
| reference height | 16 | 2 | big, signed | height of the client's reference space |

The host scales (x, y) by (video-width / reference width, video-height / reference height) into the streamed video area, clamping to the reference rectangle, then maps to the captured display. Zero width or height is rejected. The reference size is whatever the client chooses (typically its video view size in pixels). The reference Moonlight client sends reference size minus one in each dimension (to work around an NVIDIA rounding quirk); with Apollo this only shifts the far edge by a fraction of a pixel and a new client may send the plain size, but sending size minus one with x in 0..size-1 is the proven combination. Absolute events only produce output after the host has a video touch region, so send them after video starts. The host slightly delays a left-button release that follows an absolute move (about 10 ms) and, if a right-button press arrives in that window, issues the right click first; this is host behaviour, not something the client controls.

Mouse buttons (type 0x00000008 down, 0x00000009 up), size field = 5, total 9 bytes:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| button | 8 | 1 | - | 0x01 left, 0x02 middle, 0x03 right, 0x04 extra button 1 (back), 0x05 extra button 2 (forward) |

The host tracks per-button state for buttons 1 to 5 and ignores a down for an already-down button or an up for an already-up button.

Vertical scroll (type 0x0000000A), size field = 10, total 14 bytes:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| amount | 8 | 2 | big, signed | scroll distance; positive = wheel away from user (scroll up), negative = down |
| amount, repeated | 10 | 2 | big, signed | send the same value again (the host reads only the first) |
| zero | 12 | 2 | - | send zero |

Units: 120 per wheel notch (the Windows wheel delta), so a high-resolution client may send any signed value (for example 30 for a quarter notch). If the host's high-resolution scrolling option is on, the value is applied as-is; if off, the host accumulates values and emits whole 120-unit notches only (remainders are held). A client that wants predictable behaviour on both settings should send multiples of 120 for discrete wheels. The reference client only splits into exact 120 multiples when talking to genuine GFE, not to Apollo.

Horizontal scroll (type 0x55000001), size field = 6, total 10 bytes:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| amount | 8 | 2 | big, signed | positive = scroll right, negative = left; 120 per notch, same accumulation rule as vertical |

Batching rules the host applies on its own: queued consecutive relative moves are summed (with overflow protection), consecutive absolute moves with the same reference size keep only the latest, consecutive same-direction scrolls are summed. This means a client is free to send every sample without coalescing, but see the client rate rule in section 8.

### 4. Keyboard and text

Key down (type 0x00000003) and key up (0x00000004), size field = 10, total 14 bytes:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| flags | 8 | 1 | - | bit 0x01 = "key code is not normalised to a US layout" (Sunshine extension). 0 for a normal client. |
| key code | 9 | 2 | little | Windows virtual-key code in the low byte; the Moonlight convention puts 0x80 in the high byte (so the 16-bit value is 0x80xx) for every key. The host uses only the low byte (it masks the high byte off). |
| modifiers | 11 | 1 | - | bit mask of modifiers currently held: 0x01 shift, 0x02 ctrl, 0x04 alt, 0x08 meta (Windows key) |
| zero | 12 | 2 | - | send zero |

Key code space: Windows virtual-key codes (VK_*), for example 0x08 backspace, 0x0D enter, 0x1B escape, 0x20 space, 0x25-0x28 arrows, 0x30-0x39 digits, 0x41-0x5A letters, 0x5B/0x5C left/right Windows key, 0x60-0x69 numpad digits, 0x70-0x87 F1-F24, 0xA0/0xA1 left/right shift, 0xA2/0xA3 left/right control, 0xA4/0xA5 left/right alt (menu), 0xBA-0xC0 and 0xDB-0xDE the OEM punctuation keys. A non-Windows client maps its own key identifiers to these codes (the reference client does this from the physical key position, as if the keyboard were US-layout).

Behaviour on the host:
1. With flag bit 0x01 clear, the host converts the VK code to a hardware scancode using a built-in US-layout table and injects a scancode event (best game compatibility). With the flag set it injects a plain VK event (or, if the host has "always send scancodes" configured, converts through the host's current layout).
2. Keys that need the "extended key" bit (right alt, right ctrl, Insert, Delete, Home, End, Page Up/Down, arrows, numpad divide, Apps, Windows keys) get it added by the host; the client does not signal it.
3. The modifiers byte on a non-modifier key down makes the host temporarily press any of shift, ctrl, alt that it does not already believe is held, send the key, then release the temporary modifiers. Clients that send real modifier key events before the key should still fill the byte; it is harmless.
4. The host de-duplicates: key down for a key already down, or up for a key already up, is ignored. The host auto-repeats a held key itself after a configured delay and period, so the client must not generate repeat key downs.
5. The host has a user-configurable key remap table and shortcut combos applied after receipt (Solinear-specific modification); a client cannot see or control this.
6. At session end the host releases any key still held.

UTF-8 text (type 0x00000017):

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| text | 8 | variable | - | UTF-8 bytes, no terminator; length = size field minus 4 |

The reference client limit is that one packet carries one code point (1 to 4 bytes), and it splits longer strings into one packet per code point so nothing straddles a packet. The host decodes the bytes strictly (invalid UTF-8 drops the whole packet), converts to UTF-16, and injects each unit as a Unicode key event (down for all, then up for all). The text path is independent of the key path, so the reference client waits for pending reliable data to drain and sleeps 50 ms before sending text, to avoid reordering against preceding key events. The 32-byte constant in the client header bounds the text one client library call may queue; the send path then always splits it, so on the wire every text packet carries exactly one code point (size field 5 to 8).

### 5. Touch and pen (Sunshine extensions)

Gating: both need the host to advertise pen/touch support. The host advertises it through the RTSP session description attribute carrying its feature flags (a 32-bit mask): bit 0x01 = pen and touch events, bit 0x02 = controller touch/motion events. On Windows, Apollo sets 0x01 only if the OS supports synthetic pointer devices (Windows 10 1809 or later) and the host's native pen/touch option is enabled, and sets 0x02 only if the emulated gamepad type is not Xbox 360. A client must read the attribute and not send touch, pen, controller touch or motion packets when the corresponding bit is clear (the reference client refuses with an "unsupported" error). Sending them anyway is harmless but useless. Note the reference client gates motion events on bit 0x02 (the same bit as controller touch); there is no separate motion bit. Controller arrival, controller battery and horizontal scroll are not gated by any flag in the client except that the host is Sunshine-family.

Coordinates are normalised floats: (0.0, 0.0) is the top-left of the video area and (1.0, 1.0) the bottom-right; the host clamps to 0..1.

Event type codes shared by touch, pen and controller touch:

| Code | Meaning |
|---|---|
| 0x00 | hover (pointer near but not touching) |
| 0x01 | down |
| 0x02 | up |
| 0x03 | move |
| 0x04 | cancel (one pointer; only the pointer ID is meaningful) |
| 0x05 | button-only change (pen; position fields ignored) |
| 0x06 | hover leave |
| 0x07 | cancel all (all pointer IDs) |

Touch (type 0x55000002), size field = 32, total 36 bytes:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| event type | 8 | 1 | - | code above |
| reserved | 9 | 1 | - | zero |
| rotation | 10 | 2 | little | degrees 0..359 from vertical on the Y axis; 0xFFFF = unknown |
| pointer ID | 12 | 4 | little | opaque ID, constant for the life of one finger contact |
| x | 16 | 4 | float LE | normalised |
| y | 20 | 4 | float LE | normalised |
| pressure or distance | 24 | 4 | float LE | 0..1 pressure for contact events (0 = unknown); for hover it is distance from the surface (1 = farthest measurable, 0 = unknown) |
| contact area major | 28 | 4 | float LE | ellipse major axis in normalised units; 0 = unknown |
| contact area minor | 32 | 4 | float LE | minor axis; 0 means "treat as circular using major" |

Pen (type 0x55000003), total 36 bytes, size field = 32:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| event type | 8 | 1 | - | code above |
| tool type | 9 | 1 | - | 0x00 unknown, 0x01 pen, 0x02 eraser |
| pen buttons | 10 | 1 | - | bit mask: 0x01 primary, 0x02 secondary, 0x04 tertiary |
| reserved | 11 | 1 | - | zero |
| x | 12 | 4 | float LE | normalised |
| y | 16 | 4 | float LE | normalised |
| pressure or distance | 20 | 4 | float LE | as for touch |
| rotation | 24 | 2 | little | degrees 0..359; 0xFFFF unknown |
| tilt | 26 | 1 | - | degrees; 0xFF = unknown (exact range of valid values: unverified, the client header does not state it) |
| reserved | 27 | 1 | - | zero |
| contact area major | 28 | 4 | float LE | normalised; 0 unknown |
| contact area minor | 32 | 4 | float LE | normalised; 0 unknown |

Rules: the host normalises rotation modulo 360 unless it is 0xFFFF; it rescales contact area for the host display aspect. For touch and pen the host drops events that arrive before it has a video region. Pen move/hover events are batchable (host keeps the latest while the tool, buttons and event type match); down/up/cancel/leave/button-only events are never merged. Touch and pen cancel-all clears every active pointer.

### 6. Controllers

Controller number is 0-based, 0..15 (Apollo supports 16; the host rejects numbers outside its table). The bit for controller n in every "active mask" is 1 shifted left by n.

Controller arrival (type 0x55000004), size field = 12, total 16 bytes. Send once when a controller appears, before its first state packet:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| controller number | 8 | 1 | - | 0..15 |
| type | 9 | 1 | - | 0x00 unknown, 0x01 Xbox-style, 0x02 PlayStation-style, 0x03 Nintendo-style, 0x04 Steam Controller (the last is defined only by newer client libraries; Apollo's Windows host acts on 0x01 and 0x02 alone and gives every other type its default choice below) |
| capabilities | 10 | 2 | little | bit mask: 0x01 analog triggers, 0x02 rumble, 0x04 trigger rumble, 0x08 touchpad, 0x10 accelerometer, 0x20 gyroscope, 0x40 battery state, 0x80 RGB LED, 0x100 dual touchpad (newer client libraries only; when 0x100 is set the client also sets 0x08; Apollo looks at 0x08 and ignores 0x100) |
| supported buttons | 12 | 4 | little | bit mask using the button bit table below (which buttons physically exist) |

Host: ignored if the number is out of range or already allocated. It allocates a virtual controller: if the host is configured for Xbox 360 or DualShock 4 that wins; otherwise "auto" chooses DualShock 4 for type 0x02, Xbox 360 for type 0x01, and for others may choose DualShock 4 if the controller reports motion or a touchpad (host options permitting). A client that never sends arrival still works: the first multi-controller packet whose active mask has the controller's bit set allocates a default controller. Removal: send a multi-controller packet for that controller with its bit cleared from the active mask; the host destroys the virtual device (it also does so at session end).

Controller state, "multi-controller" (type 0x0000000C), size field = 30, total 34 bytes, all little-endian:

| Field | Offset | Size | Meaning |
|---|---|---|---|
| fixed marker A | 8 | 2 | constant 0x001A |
| controller number | 10 | 2 | 0..15 |
| active controller mask | 12 | 2 | bit n set for each controller currently present (all 16 bits usable; GFE only allowed 4) |
| fixed marker B | 14 | 2 | constant 0x0014 |
| button flags (low) | 16 | 2 | low 16 bits of the button bit table |
| left trigger | 18 | 1 | 0..255 unsigned, 0 released |
| right trigger | 19 | 1 | 0..255 unsigned |
| left stick X | 20 | 2 | signed, -32768..32767, positive = right |
| left stick Y | 22 | 2 | signed, positive = up (XInput convention; the host forwards it unchanged to a virtual Xbox 360 pad and inverts it into the DualShock 4 byte range itself) |
| right stick X | 24 | 2 | as above |
| right stick Y | 26 | 2 | as above |
| fixed marker C | 28 | 2 | constant 0x009C |
| button flags (high) | 30 | 2 | bits 16..31 of the button table (Sunshine extension; zero on GFE) |
| fixed marker D | 32 | 2 | constant 0x0055 |

The host reads only the controller number, active mask, both button words, triggers and sticks; the four markers are unchecked, but send them for compatibility. Triggers for a controller without analog triggers are 0 or 255.

Button bit table (32-bit value = low word | high word shifted left 16):

| Bit mask | Button |
|---|---|
| 0x00000001 | D-pad up |
| 0x00000002 | D-pad down |
| 0x00000004 | D-pad left |
| 0x00000008 | D-pad right |
| 0x00000010 | Start / Menu |
| 0x00000020 | Back / View / Select |
| 0x00000040 | left stick click |
| 0x00000080 | right stick click |
| 0x00000100 | left bumper |
| 0x00000200 | right bumper |
| 0x00000400 | Guide / Home / "special" |
| 0x00001000 | A |
| 0x00002000 | B |
| 0x00004000 | X |
| 0x00008000 | Y |
| 0x00010000 | paddle 1 |
| 0x00020000 | paddle 2 |
| 0x00040000 | paddle 3 |
| 0x00080000 | paddle 4 |
| 0x00100000 | touchpad click (Sony-style) |
| 0x00200000 | misc (Share / Capture / Mic / Mute) |

Bit 0x0800 is unused. Never set bit 31 or sign-extend the 16-bit Y value into the upper word. The reference client guards against that bug: when it is handed a button value with bit 31 set it treats it as a sign-extended 16-bit value, sends the low 16 bits and a zero high word. Host quirk: holding Back for a configured time makes the host synthesise a Home press; a negative timeout in host config disables that.

Controller touch (type 0x55000005), total 28 bytes, size field = 24 (28 minus 4):

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| controller number | 8 | 1 | - | 0..15 |
| event type | 9 | 1 | - | codes in section 5 (0x00-0x07) |
| reserved | 10 | 1 | - | zero |
| touchpad index | 11 | 1 | - | 0 or 1 (1 only for dual-touchpad controllers). Client sends it; the vendored host header treats this byte as reserved and ignores it (so on Apollo every event lands on touchpad 0). |
| pointer ID | 12 | 4 | little | finger ID on the pad |
| x | 16 | 4 | float LE | 0..1 across the pad |
| y | 20 | 4 | float LE | 0..1 |
| pressure | 24 | 4 | float LE | 0..1 |

Gated by feature-flag bit 0x02, and the host drops it if the controller was never allocated. Apollo's Windows host only acts on it when the virtual pad is a DualShock 4, tracks at most two fingers, and handles only down, move, up, cancel and cancel-all; hover (0x00), button-only (0x05) and hover-leave (0x06) are dropped with a warning, as is a move or up for a pointer it never saw go down.

Controller motion (type 0x55000006), total 24 bytes, size field = 20:

| Field | Offset | Size | Endianness | Meaning |
|---|---|---|---|---|
| controller number | 8 | 1 | - | 0..15 |
| motion type | 9 | 1 | - | 0x01 accelerometer, 0x02 gyroscope |
| reserved | 10 | 2 | - | zero |
| x | 12 | 4 | float LE | |
| y | 16 | 4 | float LE | |
| z | 20 | 4 | float LE | |

Units: accelerometer in metres per second squared including gravity; gyroscope in degrees per second. Axis assignment follows SDL's sensor convention for game controllers (the client library's header points there); the host copies x, y, z straight into the virtual DualShock 4's X, Y, Z after scaling, and its idle value for a controller lying flat is accelerometer (0, +9.81, 0), gyroscope (0, 0, 0). Apollo's Windows host asks for both sensors at 100 Hz as soon as it creates a DualShock 4 pad. Only send motion for a sensor after the host has asked for it through the host-to-client motion-event-state control message (carries controller number, report rate in Hz, and motion type); stop when it disables it. This request and the rumble/LED/trigger messages are in the control-stream section.

Controller battery (type 0x55000007), total 12 bytes, size field = 8:

| Field | Offset | Size | Meaning |
|---|---|---|---|
| controller number | 8 | 1 | 0..15 |
| battery state | 9 | 1 | 0x00 unknown, 0x01 not present, 0x02 discharging, 0x03 charging, 0x04 connected but not charging, 0x05 full |
| percentage | 10 | 1 | 0..100, 0xFF = unknown |
| reserved | 11 | 1 | zero |

Haptics and feedback come back the other way, as host-to-client control messages (rumble 0x010B, trigger rumble 0x5500, motion enable 0x5501, LED colour 0x5502, adaptive triggers 0x5503), not as input packets. See the control-stream section.

### 7. Sizes at a glance

| Packet | Size field | Total bytes |
|---|---|---|
| relative mouse | 8 | 12 |
| absolute mouse | 14 | 18 |
| mouse button | 5 | 9 |
| vertical scroll | 10 | 14 |
| horizontal scroll | 6 | 10 |
| key | 10 | 14 |
| text | 4 + n | 8 + n |
| touch | 32 | 36 |
| pen | 32 | 36 |
| controller arrival | 12 | 16 |
| controller state | 30 | 34 |
| controller touch | 24 | 28 |
| controller motion | 20 | 24 |
| controller battery | 8 | 12 |

(Size field = total minus 4 in every row. Controller touch is 28 total, size field 24; the offsets in the per-packet tables are authoritative.)

### 8. Client batching and rate rules (what the reference client does)

1. A dedicated send thread drains a queue of up to 150 pending input packets; further input is dropped when the queue is full.
2. Mouse move (relative or absolute): at most one packet per millisecond. Relative deltas that arrive in the meantime are added to the pending delta; absolute events overwrite the pending position. Before sleeping to honour the interval the client flushes already-queued data.
3. Pen hover/move: at most one per millisecond; consecutive pen packets with the same event type and button state are collapsed to the last one.
4. Motion: only the newest sample per controller and sensor is kept.
5. Controller state: a new state for a controller is merged into a still-unsent packet for that controller, unless a button bit changed, in which case a new packet is started so the exact axis values at the moment of the button change are delivered.
6. Text: one packet per code point, preceded by a drain-and-50 ms wait.
7. Touch hover/move and controller touch hover/move are sent unreliable; all state changes reliable.

The host also batches on receipt (section 3), so these rules are an optimisation for latency, not a protocol requirement. A new client needs none of them if it keeps input under a few hundred packets per second per type.

## Solinear's own additions (not part of the stock protocol)

Solinear's patched clients and hosts carry their own extras, defined in `moonlight-patches/` and the Solinear host
code: an in-stream toolbar, headless pairing, gaming-mode reports and the control-channel messages they use. They
are not described here. Our client takes them up only when it merges into Solinear, and each one gets its own
section then.
