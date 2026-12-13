# Container image

The image packages the client with everything it needs to talk to the xiaozhi
server: ALSA, the PulseAudio client library, Opus and SpeexDSP. A runner
supplies two endpoint URLs, a device identity and, if audio is not on the local
sound card, a way to reach PulseAudio.

## Build

From a checked out repository:

```bash
docker build -f docker/Dockerfile -t xiaozhi-linux-rs:local .
```

There is no pin inside the Dockerfile: the build uses the commit you checked
out, and the tag you pass is your own label. Built and checked with Rust 1.100.1
on `rust:1.100.1-slim-bookworm`; `rust-version` in `Cargo.toml` states the
minimum (`1.85`, required by `edition = "2024"`).

Compose can build the same thing straight from the repository, so a deployment
needs no local clone:

```yaml
services:
  client:
    image: xiaozhi-linux-rs:local
    build:
      context: https://github.com/Buxxter/xiaozhi_linux_rs.git#capsula
      dockerfile: docker/Dockerfile
```

`docker compose up -d --build` then fetches the current branch and rebuilds; a
version bump needs no edit of the compose file.

`docker/compose.yml` is the same stack as a local reference file: it builds from
the checked-out repository and is what the smoke test runs. It is meant to be
copied and adapted, not included from another project — a deployment's compose
carries its own addresses, mounts and names, and Compose merges the two models
by rules of its own.

## Where the audio comes from

The client always opens the ALSA device named `default`. How that name reaches a
sound card is the runner's business, so the image ships no `/etc/asound.conf`.
Each case below is a choice, not a requirement. In every example the two URLs
are required:

```
-e XIAOZHI_WS_URL=ws://<server>:8989/xiaozhi/v1/
-e XIAOZHI_OTA_URL=http://<server>:8989/xiaozhi/ota/
```

### Local sound card, no PulseAudio

Nothing to configure: `default` is the local card, the devices are passed in.

```bash
docker run -d --name xiaozhi --network host \
  --device /dev/snd \
  -e XIAOZHI_WS_URL=ws://<server>:8989/xiaozhi/v1/ \
  -e XIAOZHI_OTA_URL=http://<server>:8989/xiaozhi/ota/ \
  -e DEVICE_ID=<speaker-mac> \
  xiaozhi-linux-rs:local
```

### PulseAudio on the same host

The client still opens ALSA, so a small bridge file is needed:

```bash
printf 'pcm.!default { type pulse }\nctl.!default { type pulse }\n' > asound.conf
```

```bash
docker run -d --name xiaozhi --network host \
  -e PULSE_SERVER=unix:/run/user/1000/pulse/native \
  -e XIAOZHI_WS_URL=ws://<server>:8989/xiaozhi/v1/ \
  -e XIAOZHI_OTA_URL=http://<server>:8989/xiaozhi/ota/ \
  -e DEVICE_ID=<speaker-mac> \
  -v /run/user/1000/pulse:/run/user/1000/pulse \
  -v "$PWD/asound.conf:/etc/asound.conf:ro" \
  xiaozhi-linux-rs:local
```

`/run/user/1000` is the session of user 1000: substitute your own `id -u` and
make sure the container user may open the socket.

### PulseAudio on another machine

Audio travels over TCP. `PULSE_SOURCE` and `PULSE_SINK` pick the endpoints on
that server; the same `asound.conf` bridge is mounted.

```bash
docker run -d --name xiaozhi --network host \
  -e PULSE_SERVER=tcp:<pulse-host>:4713 \
  -e PULSE_SOURCE=micboost_echo_cancel \
  -e PULSE_SINK=master \
  -e XIAOZHI_WS_URL=ws://<server>:8989/xiaozhi/v1/ \
  -e XIAOZHI_OTA_URL=http://<server>:8989/xiaozhi/ota/ \
  -e DEVICE_ID=<speaker-mac> \
  -v "$PWD/asound.conf:/etc/asound.conf:ro" \
  xiaozhi-linux-rs:local
```

The remote side must accept TCP clients (in PulseAudio that is
`module-native-protocol-tcp`, usually restricted to your subnet), and the source
and sink names must exist there.

## Environment

| Variable          | Meaning                                                   | Default          |
| ----------------- | --------------------------------------------------------- | ---------------- |
| `XIAOZHI_WS_URL`  | WebSocket URL, for example `ws://host:8989/xiaozhi/v1/`   | required         |
| `XIAOZHI_OTA_URL` | OTA URL, for example `http://host:8989/xiaozhi/ota/`      | required         |
| `DEVICE_ID`       | device identity sent as `Device-Id` (the speaker MAC)     | required         |
| `CONFIG_DIR`      | where the rendered config is written                      | `/etc/xiaozhi`   |
| `CONFIG_TEMPLATE` | template rendered with `envsubst`                         | `/usr/share/xiaozhi/xiaozhi_config.template.json` |

The `PULSE_*` variables are read by the PulseAudio client library, not by the
entrypoint; they are listed here because a run command normally sets them.

| Variable        | Meaning                                             | Default          |
| --------------- | --------------------------------------------------- | ---------------- |
| `PULSE_SERVER`  | PulseAudio address (`tcp:<host>:4713`, `unix:...`)  | libpulse default |
| `PULSE_SOURCE`  | microphone source name on that server               | libpulse default |
| `PULSE_SINK`    | speaker sink name on that server                    | libpulse default |

`XIAOZHI_WS_URL`, `XIAOZHI_OTA_URL` and `DEVICE_ID` are the only placeholders in
the template. Anything else in `xiaozhi_config.json` can be changed by mounting
your own template over `CONFIG_TEMPLATE`.

## Config and state

The config is written to `/etc/xiaozhi/xiaozhi_config.json` and passed to the
client as `--config`. The template lives outside that directory, so mounting the
config directory does not hide it. Behaviour on start:

| Situation                                   | What happens                              |
| ------------------------------------------- | ----------------------------------------- |
| config directory is not mounted             | rendered from the environment every start |
| directory is mounted, no config file in it  | rendered from the environment             |
| directory is mounted and the file is there  | kept untouched                            |
| the config file itself is mounted           | kept untouched                            |

Files are created as `root`; if you bind-mount a host directory and want to edit
them as your user, run the container with `user: "<uid>:<gid>"` and make sure the
mounted directory belongs to that user.

The client id is not stored anywhere: it is derived from `DEVICE_ID`
(UUIDv5), so the same speaker always presents the same `Client-Id`, on any
machine, and a different `DEVICE_ID` gives a different one. There is no state
file to keep or to lose; `/data` stays free for caches and logs.

## Server side

Device activation must be enabled on the server. With it off, OTA returns no
activation code, the client works over WebSocket anyway, and the device never
appears in the admin panel — so there is nothing to bind an agent and its TTS
settings to. With activation on, OTA returns a code, the device appears under
its `Device-Id`, and it can be bound to an agent.

## Dialog trigger

The client opens a session on UDP `5678`:

```bash
printf '%s' '{"type":"session","state":"start"}' > /dev/udp/127.0.0.1/5678
printf '%s' '{"type":"session","state":"stop"}'  > /dev/udp/127.0.0.1/5678
printf '%s' '{"type":"abort"}'                   > /dev/udp/127.0.0.1/5678
```

See the main README for the protocol side.
