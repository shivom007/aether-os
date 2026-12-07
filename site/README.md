# Aether-OS Product & Download Site (`site/`)

Standalone static landing and app download page for **Aether-OS** (`index.html`).

## Local Preview

```powershell
python -m http.server 8080 --directory site
```

Then open <http://localhost:8080>.

## Deploy Anywhere (Static Hosting)

- **GitHub Pages:** Settings -> Pages -> Deploy from a branch / GitHub Actions pointing to `site/`.
- **Cloudflare Pages / Netlify / Vercel Static:** Set publish directory to `site` (no build command needed).

## How Download Links Auto-Populate

`site/index.html` fetches the latest release metadata from GitHub Releases (`https://api.github.com/repos/shivom007/aether-os/releases/latest`) and automatically matches `.msi`, `.apk`, `.deb`, `.dmg`, and companion `.sha256` files.

To publish your installers via the existing [release workflow](../.github/workflows/release.yml) or manually:

1. Create a signed release tag or upload `aether-os-0.1.0-x86_64.msi` + `app-release.apk` (and their `.sha256` files) under a GitHub Release on `shivom007/aether-os`.
2. Visitors' OS is detected automatically and direct download + checksum buttons go live without redeploying the site.
