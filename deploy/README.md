# Deploying the editor (app.foliolum.app)

`.github/workflows/deploy.yml` runs on every push to `main`: it calls CI (`ci.yml`) first and deploys
only if CI passes. By hand: `fj run dispatch foliolum deploy.yml main`. It never runs for a pull request.

| Step | Where | What |
|---|---|---|
| web | `tdp-linux` | `trunk build` with the size-tuned `web` profile, then `image/prepare.sh dist/web build/image` |
| image | `tdp-build-foliolum` (doodledeutsch-build) | `docker build` of that context, push to `git.cluster.thedoodleproject.net/fleet/foliolum-app:sha-<commit>-r<run>-<attempt>` (the edge pulls it as `doodlemanage.tail890bc.ts.net:5004/fleet/foliolum-app:…`), `smoke-image.sh` and `e2e-image.sh` (the editor in Chromium, under the real policy) on the pushed image |
| deploy | `edge-deploy-foliolum-app` | `edge-ssh sync foliolum-app-stack` with `doodlessd/`, then `edge-ssh run foliolum-app-stack deploy.sh <image>` |

- **image/**: unprivileged nginx serving the web build, with gzip copies beside the large files.
  `prepare.sh` writes the Content-Security-Policy: `'self'` plus the sha256 of the page's one inline
  loader script and one inline style, and `'wasm-unsafe-eval'` so the page can compile its own wasm.
  No other origin.
- **doodlessd/**: the stack in `/home/derek/foliolum-app-stack`, on `127.0.0.1:18117`, reached only
  through the public-fleet Cloudflare tunnel. `deploy.sh` pins the image in `.env`
  (`FOLIOLUM_APP_IMAGE=`), waits for the health checks, runs `smoke.sh`, and puts the previous `.env`
  and images back if a pull, the start, a health check or the smoke fails. fleet-mirror copies the compose file and that line to doodlessd2.
- **smoke.sh** checks a running container: health, headers, the wasm's type, caching and gzip, and that
  the CSP holds the hash of the loader the page actually carries. It needs only docker on the host.

Try an image locally: `deploy/image/prepare.sh dist/web /tmp/ctx && docker build -t foliolum-app /tmp/ctx && deploy/smoke-image.sh foliolum-app`.

Not checked automatically: opening and exporting a .pub under the release policy.
