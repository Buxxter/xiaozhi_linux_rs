# Container image

Builds the client from this repository and packages it so that a runner only
has to supply a server, a device identity and audio endpoints.

```bash
docker build -f docker/Dockerfile -t xiaozhi-linux-rs:$(git rev-parse --short HEAD) .
```

The image is built from the checked out commit; there is no pin inside the
Dockerfile, the tag you give is the pin. Built and checked with Rust 1.100.1 on
the `rust:1.100.1-slim-bookworm` image; `rust-version` in `Cargo.toml` states
the minimum (`1.85`, required by `edition = "2024"`).

The client opens ALSA `default` for capture and playback. How that name reaches
the sound card is the runner's business, so the image ships no `/etc/asound.conf`.
Pick the case that matches your machine.

## Local sound card, no PulseAudio

The container gets the ALSA devices directly. No `asound.conf` needed: `default`
is the local card.

```bash
docker run -d --name xiaozhi --network host \
  --device /dev/snd \
  -e SRV_HOST=<server> \
  -e SRV_WS_PORT=8989 \
  -e DEVICE_ID=<column-mac> \
  -v "$PWD/state:/data" \
  xiaozhi-linux-rs:<tag>
```

## PulseAudio on the same host

The socket is mounted in, so the client reaches the user's PulseAudio daemon.
This needs the ALSA→PulseAudio bridge, because the client still opens ALSA:

```bash
cat > asound.conf <<'EOF'
pcm.!default { type pulse }
ctl.!default { type pulse }
EOF
```

```bash
docker run -d --name xiaozhi --network host \
  -e PULSE_SERVER=unix:/run/user/1000/pulse/native \
  -v /run/user/1000/pulse:/run/user/1000/pulse \
  -v "$PWD/asound.conf:/etc/asound.conf:ro" \
  -e SRV_HOST=<server> \
  -e SRV_WS_PORT=8989 \
  -e DEVICE_ID=<column-mac> \
  -v "$PWD/state:/data" \
  xiaozhi-linux-rs:<tag>
```

`/run/user/1000` is the session of user 1000; substitute your own `id -u` and
make sure the container user may open the socket.

## PulseAudio on another machine

Audio travels over TCP; `PULSE_SOURCE` and `PULSE_SINK` pick the endpoints on
that server. Mount the same `asound.conf` as above.

```bash
docker run -d --name xiaozhi --network host \
  -e PULSE_SERVER=tcp:<pulse-host>:4713 \
  -e PULSE_SOURCE=micboost_echo_cancel \
  -e PULSE_SINK=master \
  -v "$PWD/asound.conf:/etc/asound.conf:ro" \
  -e SRV_HOST=<server> \
  -e SRV_WS_PORT=8989 \
  -e DEVICE_ID=<column-mac> \
  -v "$PWD/state:/data" \
  xiaozhi-linux-rs:<tag>
```

The server side must accept TCP clients (in PulseAudio that is
`module-native-protocol-tcp`, usually restricted to your subnet) and the source
and sink names must exist there.

## Environment

| Variable           | Meaning                                              | Default                                  |
| ------------------ | ---------------------------------------------------- | ---------------------------------------- |
| `SRV_HOST`         | server host for WebSocket and OTA                    | required                                 |
| `SRV_WS_PORT`      | server WebSocket/OTA port                            | `8989`                                   |
| `DEVICE_ID`        | device identity sent as `Device-Id`                  | required                                 |
| `CLIENT_ID`        | client UUID; generated once into `CONFIG_DIR`        | generated                                |
| `CONFIG_DIR`       | where `xiaozhi_config.json` and `client_id` live      | `/data`                                  |
| `CONFIG_TEMPLATE`  | template rendered with `envsubst`                    | `/etc/xiaozhi/xiaozhi_config.template.json` |
| `RECREATE_CONFIG`  | `1` re-renders an existing config                    | `0`                                      |
| `PULSE_SERVER`     | PulseAudio server address (`tcp:<host>:4713`, `unix:...`) | libpulse default                    |
| `PULSE_SOURCE`     | microphone source name on that server                | libpulse default                         |
| `PULSE_SINK`       | speaker sink name on that server                     | libpulse default                         |

`SRV_HOST`, `SRV_WS_PORT`, `DEVICE_ID` and `CLIENT_ID` are the only placeholders
in the template. Anything else in `xiaozhi_config.json` can be overridden by
mounting your own template over `CONFIG_TEMPLATE`.

The `PULSE_*` variables are read by the PulseAudio client library, not by the
entrypoint; they are listed above because a run command normally sets them.

## Dialog trigger

The client opens a session on UDP `5678`
(`{"type":"session","state":"start"|"stop"}`, `{"type":"abort"}`); see the main
README for the protocol side.
