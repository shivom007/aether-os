"use client"

import { useEffect, useMemo, useState } from "react"
import {
  Check,
  CheckCircle2,
  Copy,
  Download,
  ExternalLink,
  Laptop,
  Monitor,
  QrCode,
  ShieldCheck,
  Smartphone,
  Terminal,
} from "lucide-react"
import {
  detectClientPlatform,
  formatBytes,
  GITHUB_REPO_URL,
  LATEST_RELEASE_URL,
  matchReleaseAsset,
  PLATFORMS,
  RELEASES_API_URL,
  RELEASES_URL,
  type GithubReleaseInfo,
  type PlatformId,
} from "@/lib/releases"

const platformIcons = {
  windows: Monitor,
  android: Smartphone,
  linux: Terminal,
  macos: Laptop,
} as const

export function DownloadCenter() {
  const [detectedOs, setDetectedOs] = useState<PlatformId>("windows")
  const [release, setRelease] = useState<GithubReleaseInfo | null>(null)
  const [copiedCmd, setCopiedCmd] = useState<"ps" | "bash" | null>(null)

  useEffect(() => {
    setDetectedOs(detectClientPlatform(window.navigator.userAgent))

    let active = true
    const controller = new AbortController()
    fetch(RELEASES_API_URL, {
      headers: { Accept: "application/vnd.github+json" },
      signal: controller.signal,
    })
      .then((res) => (res.ok ? res.json() : null))
      .then((data: GithubReleaseInfo | null) => {
        if (active && data && Array.isArray(data.assets)) {
          setRelease(data)
        }
      })
      .catch(() => {
        // Offline, rate-limited, or pre-release: gracefully fall back to GitHub Releases.
      })

    return () => {
      active = false
      controller.abort()
    }
  }, [])

  const recommendedPlatform = useMemo(
    () => PLATFORMS.find((p) => p.id === detectedOs) ?? PLATFORMS[0],
    [detectedOs]
  )

  const resolvedAssets = useMemo(() => {
    const assets = release?.assets ?? []
    return Object.fromEntries(
      PLATFORMS.map((platform) => [platform.id, matchReleaseAsset(assets, platform)])
    ) as Record<PlatformId, ReturnType<typeof matchReleaseAsset>>
  }, [release])

  const releaseLabel = release?.tag_name || "Latest Release"
  const releaseDate = release?.published_at
    ? new Date(release.published_at).toLocaleDateString("en-US", {
        year: "numeric",
        month: "short",
        day: "numeric",
      })
    : null
  const recommendedAsset = resolvedAssets[recommendedPlatform.id]
  const recommendedHref = recommendedAsset?.primary?.browser_download_url ?? LATEST_RELEASE_URL

  const psVerifyCmd = `Get-FileHash -Algorithm SHA256 .\\${recommendedAsset?.primary?.name ?? "aether-os-0.1.0-x86_64.msi"}`
  const bashVerifyCmd = `sha256sum -c ${resolvedAssets.linux?.checksum?.name ?? "aether-os-0.1.0-amd64.deb.sha256"}`

  async function copyCommand(kind: "ps" | "bash", text: string) {
    try {
      await navigator.clipboard.writeText(text)
      setCopiedCmd(kind)
      setTimeout(() => setCopiedCmd(null), 1800)
    } catch {
      // Clipboard API unavailable in non-HTTPS contexts.
    }
  }

  return (
    <div className="relative z-10 mx-auto max-w-7xl px-5 py-14 sm:px-8 sm:py-20">
      {/* Recommended OS Hero */}
      <div className="rounded-xl border border-emerald-300/25 bg-[#080d10]/90 p-6 shadow-2xl shadow-emerald-950/20 sm:p-10">
        <div className="flex flex-col justify-between gap-8 lg:flex-row lg:items-center">
          <div className="max-w-2xl">
            <div className="mb-4 flex flex-wrap items-center gap-2.5 text-xs uppercase tracking-[0.2em]">
              <span className="rounded border border-emerald-300/30 bg-emerald-300/10 px-3 py-1 text-emerald-200">
                {releaseLabel}
              </span>
              {releaseDate ? (
                <span className="text-slate-400">Published {releaseDate}</span>
              ) : (
                <span className="text-slate-400">Signed Release Builds</span>
              )}
            </div>
            <h1 className="text-4xl font-semibold tracking-tight text-white sm:text-5xl">
              Download Aether-OS Apps
            </h1>
            <p className="mt-4 text-base leading-7 text-slate-400 sm:text-lg">
              One pure-Rust zero-knowledge core across Windows, Android, Linux, and macOS. Sync encrypted vaults, cloud accounts, and local device folders directly over embedded <span className="text-slate-200">iroh</span> P2P or Tailscale.
            </p>
          </div>

          <div className="flex flex-col gap-3 rounded-lg border border-slate-800 bg-slate-950/90 p-5 sm:min-w-[320px]">
            <p className="text-xs uppercase tracking-[0.2em] text-emerald-300">
              Recommended for {recommendedPlatform.name}
            </p>
            <p className="text-sm text-slate-300">
              {recommendedAsset?.primary?.name ?? recommendedPlatform.defaultFilename}
              {recommendedAsset?.primary?.size
                ? ` · ${formatBytes(recommendedAsset.primary.size)}`
                : ""}
            </p>
            <a
              href={recommendedHref}
              target={recommendedAsset?.primary ? undefined : "_blank"}
              rel="noreferrer"
              className="inline-flex items-center justify-center gap-2 rounded bg-emerald-300 px-5 py-3 text-sm font-semibold text-slate-950 transition hover:bg-emerald-200"
            >
              <Download className="size-4" />
              Download {recommendedPlatform.packageFormat}
            </a>
            <div className="flex items-center justify-between text-xs text-slate-400">
              <a
                href={RELEASES_URL}
                target="_blank"
                rel="noreferrer"
                className="inline-flex items-center gap-1 hover:text-emerald-300"
              >
                All GitHub Releases <ExternalLink className="size-3" />
              </a>
              <a
                href={GITHUB_REPO_URL}
                target="_blank"
                rel="noreferrer"
                className="hover:text-sky-300"
              >
                Source on GitHub
              </a>
            </div>
          </div>
        </div>
      </div>

      {/* 4-Platform Grid */}
      <section className="mt-12">
        <div className="mb-6 flex flex-col justify-between gap-3 sm:flex-row sm:items-end">
          <div>
            <p className="text-xs uppercase tracking-[0.24em] text-emerald-300">Installers &amp; Packages</p>
            <h2 className="mt-2 text-2xl font-semibold text-white sm:text-3xl">
              Choose your platform
            </h2>
          </div>
          <p className="text-xs text-slate-400">
            Desktop installers include both the GUI app and <code className="text-emerald-300">aether-cli</code>.
          </p>
        </div>

        <div className="grid gap-5 md:grid-cols-2">
          {PLATFORMS.map((platform) => {
            const Icon = platformIcons[platform.id]
            const matched = resolvedAssets[platform.id]
            const isDetected = platform.id === detectedOs
            const downloadHref = matched?.primary?.browser_download_url ?? LATEST_RELEASE_URL
            const fileName = matched?.primary?.name ?? platform.defaultFilename
            const sizeText = matched?.primary?.size ? formatBytes(matched.primary.size) : null

            return (
              <article
                key={platform.id}
                className={`flex flex-col justify-between rounded-xl border p-6 transition ${
                  isDetected
                    ? "border-emerald-300/40 bg-slate-950/90 shadow-lg shadow-emerald-950/20"
                    : "border-slate-800 bg-slate-950/70 hover:border-slate-700"
                }`}
              >
                <div>
                  <div className="flex items-start justify-between gap-4">
                    <div className="flex items-center gap-3">
                      <div className="flex size-11 items-center justify-center rounded-lg border border-emerald-300/20 bg-emerald-300/10 text-emerald-300">
                        <Icon className="size-5" />
                      </div>
                      <div>
                        <h3 className="text-xl font-semibold text-white">{platform.name}</h3>
                        <p className="text-xs text-slate-400">{platform.osLabel}</p>
                      </div>
                    </div>
                    <span className="rounded border border-slate-700 bg-slate-900 px-2.5 py-1 font-mono text-[11px] text-sky-200">
                      {platform.packageFormat}
                    </span>
                  </div>

                  <p className="mt-4 text-sm leading-6 text-slate-300">{platform.summary}</p>

                  <ul className="mt-4 space-y-2">
                    {platform.highlights.map((item) => (
                      <li key={item} className="flex items-start gap-2 text-xs text-slate-400">
                        <CheckCircle2 className="mt-0.5 size-3.5 shrink-0 text-emerald-300" />
                        <span>{item}</span>
                      </li>
                    ))}
                  </ul>
                </div>

                <div className="mt-6 border-t border-slate-800/80 pt-4">
                  <div className="mb-3 flex flex-wrap items-center justify-between gap-2 text-xs text-slate-400">
                    <span className="font-mono text-slate-300">
                      {fileName}
                      {sizeText ? ` (${sizeText})` : ""}
                    </span>
                    <span>{platform.requirements}</span>
                  </div>
                  <div className="flex flex-wrap gap-2.5">
                    <a
                      href={downloadHref}
                      target={matched?.primary ? undefined : "_blank"}
                      rel="noreferrer"
                      className={`inline-flex flex-1 items-center justify-center gap-2 rounded px-4 py-2.5 text-sm font-semibold transition ${
                        isDetected
                          ? "bg-emerald-300 text-slate-950 hover:bg-emerald-200"
                          : "border border-emerald-300/35 bg-emerald-300/10 text-emerald-200 hover:bg-emerald-300/20"
                      }`}
                    >
                      <Download className="size-4" />
                      {matched?.primary ? `Download ${platform.packageFormat}` : `Get on GitHub Releases`}
                    </a>
                    {matched?.checksum ? (
                      <a
                        href={matched.checksum.browser_download_url}
                        className="inline-flex items-center justify-center gap-1.5 rounded border border-slate-700 px-3 py-2.5 font-mono text-xs text-slate-300 hover:border-sky-300 hover:text-sky-200"
                      >
                        .sha256
                      </a>
                    ) : null}
                  </div>
                </div>
              </article>
            )
          })}
        </div>
      </section>

      {/* SHA-256 Verification + 3-Step Pairing */}
      <section className="mt-14 grid gap-6 lg:grid-cols-2">
        <div className="rounded-xl border border-slate-800 bg-[#080b0f] p-6">
          <div className="flex items-center gap-2.5 text-emerald-300">
            <ShieldCheck className="size-5" />
            <h2 className="text-lg font-semibold text-white">Verify Checksums (SHA-256)</h2>
          </div>
          <p className="mt-2 text-sm text-slate-400">
            Every release artifact ships with a matching <code className="text-slate-200">.sha256</code> digest signed by the release pipeline.
          </p>

          <div className="mt-5 space-y-4">
            <div className="rounded-lg border border-slate-800 bg-slate-950 p-3.5">
              <div className="mb-2 flex items-center justify-between text-xs text-slate-400">
                <span>Windows PowerShell</span>
                <button
                  type="button"
                  onClick={() => copyCommand("ps", psVerifyCmd)}
                  className="inline-flex items-center gap-1 text-emerald-300 hover:text-emerald-200"
                >
                  {copiedCmd === "ps" ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
                  {copiedCmd === "ps" ? "Copied" : "Copy"}
                </button>
              </div>
              <pre className="overflow-x-auto font-mono text-xs text-sky-200">{psVerifyCmd}</pre>
            </div>

            <div className="rounded-lg border border-slate-800 bg-slate-950 p-3.5">
              <div className="mb-2 flex items-center justify-between text-xs text-slate-400">
                <span>Linux / macOS Terminal</span>
                <button
                  type="button"
                  onClick={() => copyCommand("bash", bashVerifyCmd)}
                  className="inline-flex items-center gap-1 text-emerald-300 hover:text-emerald-200"
                >
                  {copiedCmd === "bash" ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
                  {copiedCmd === "bash" ? "Copied" : "Copy"}
                </button>
              </div>
              <pre className="overflow-x-auto font-mono text-xs text-sky-200">{bashVerifyCmd}</pre>
            </div>
          </div>
        </div>

        <div className="rounded-xl border border-slate-800 bg-[#080b0f] p-6">
          <div className="flex items-center gap-2.5 text-emerald-300">
            <QrCode className="size-5" />
            <h2 className="text-lg font-semibold text-white">Pair Desktop &amp; Android in 60 Seconds</h2>
          </div>
          <p className="mt-2 text-sm text-slate-400">
            Zero central accounts needed. Encrypted catalogs, cloud tokens, and local folders sync peer-to-peer.
          </p>

          <ol className="mt-5 space-y-4">
            <li className="flex gap-3">
              <span className="flex size-6 shrink-0 items-center justify-center rounded-full border border-emerald-300/30 bg-emerald-300/10 font-mono text-xs font-semibold text-emerald-200">
                1
              </span>
              <div className="text-sm text-slate-300">
                <p className="font-medium text-white">Install Desktop &amp; Android</p>
                <p className="mt-0.5 text-xs leading-5 text-slate-400">
                  Run the Windows <code className="text-slate-200">.msi</code> (or Linux/macOS package), and install <code className="text-slate-200">app-release.apk</code> on Android (allow “Install unknown apps” for your browser/files app).
                </p>
              </div>
            </li>
            <li className="flex gap-3">
              <span className="flex size-6 shrink-0 items-center justify-center rounded-full border border-emerald-300/30 bg-emerald-300/10 font-mono text-xs font-semibold text-emerald-200">
                2
              </span>
              <div className="text-sm text-slate-300">
                <p className="font-medium text-white">Scan the Single-Use QR Code</p>
                <p className="mt-0.5 text-xs leading-5 text-slate-400">
                  In Desktop Settings open <span className="text-slate-200">Generate Pairing QR</span> and scan it from Android. Key exchange completes automatically over embedded <span className="text-slate-200">iroh</span> P2P or Tailscale.
                </p>
              </div>
            </li>
            <li className="flex gap-3">
              <span className="flex size-6 shrink-0 items-center justify-center rounded-full border border-emerald-300/30 bg-emerald-300/10 font-mono text-xs font-semibold text-emerald-200">
                3
              </span>
              <div className="text-sm text-slate-300">
                <p className="font-medium text-white">Create Vaults &amp; Mount Anywhere</p>
                <p className="mt-0.5 text-xs leading-5 text-slate-400">
                  Link Google Drive, Dropbox, S3/R2/B2, or local device folders, export a printed Recovery Kit, and stream 4K seekable video or mount folders natively.
                </p>
              </div>
            </li>
          </ol>
        </div>
      </section>
    </div>
  )
}
