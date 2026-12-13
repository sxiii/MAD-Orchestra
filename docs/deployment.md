# Deployment

Part of the [README](../README.md).



### systemd (bare metal)

`packaging/mad-orchestra.service` is a systemd unit for the read-only API
daemon; install the binary to `/usr/local/bin` and adjust paths.

### Docker / Coolify

`Dockerfile` (multi-stage, non-root, `/health` healthcheck) and
`docker-compose.yml` ship the read-only control API + embedded UI. The
workspace (`project.toml`, `agents/`) is mounted read-only from the repo;
`orchestra.db`, `PLAN.md`/`STATE.md` persist in the `mad-data` volume.

```sh
docker compose up -d          # serves 0.0.0.0:7878 inside the container
curl http://127.0.0.1:7878/health
```

On **Coolify**: New Resource → Docker Compose (this repo). Coolify's proxy
routes your domain to container port 7878 automatically — the compose file
deliberately has no host port binding or Traefik labels. Set `MAD_UI_TOKEN`
in the Coolify environment (it gates the `/api/*` control endpoints; the
read-only endpoints and embedded UI stay open). Point the engine via
`base_url` in `project.toml` or `$MAD_BASE_URL`.
