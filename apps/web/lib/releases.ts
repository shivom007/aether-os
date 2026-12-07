export const GITHUB_OWNER = "shivom007"
export const GITHUB_REPO = "aether-os"
export const GITHUB_REPO_URL = `https://github.com/${GITHUB_OWNER}/${GITHUB_REPO}`
export const RELEASES_URL = `${GITHUB_REPO_URL}/releases`
export const LATEST_RELEASE_URL = `${GITHUB_REPO_URL}/releases/latest`
export const RELEASES_API_URL = `https://api.github.com/repos/${GITHUB_OWNER}/${GITHUB_REPO}/releases/latest`

export type PlatformId = "windows" | "android" | "linux" | "macos"

export interface PlatformInfo {
  id: PlatformId
  name: string
  osLabel: string
  packageFormat: string
  defaultFilename: string
  requirements: string
  summary: string
  highlights: string[]
  fileExtensions: string[]
}

export interface GithubReleaseAsset {
  name: string
  browser_download_url: string
  size: number
  content_type?: string
}

export interface GithubReleaseInfo {
  tag_name: string
  name?: string
  published_at?: string
  html_url?: string
  assets: GithubReleaseAsset[]
}

export const PLATFORMS: PlatformInfo[] = [
  {
    id: "windows",
    name: "Windows Desktop",
    osLabel: "Windows 10 / 11 (x64)",
    packageFormat: ".msi Installer",
    defaultFilename: "aether-os-0.1.0-x86_64.msi",
    requirements: "Windows 10 or 11 (64-bit) · ~45 MB",
    summary: "Full Rust Desktop app + aether-cli, native Windows drive mount, system tray, and encrypted peer server.",
    highlights: [
      "Embedded iroh QUIC P2P + Tailscale TLS peer sync",
      "Hardware-accelerated encrypted video streaming & WebDAV mount",
      "Single-click Recovery Kit HTML/QR export & storage migration",
    ],
    fileExtensions: [".msi", ".exe"],
  },
  {
    id: "android",
    name: "Android App",
    osLabel: "Android 8.0+ (ARM64 / x86_64)",
    packageFormat: "Signed .apk",
    defaultFilename: "app-release.apk",
    requirements: "Android 8.0 (API 26)+ · ~52 MB",
    summary: "Jetpack Compose client backed by the same pure-Rust engine over JNI with biometric unlock and background sync.",
    highlights: [
      "Biometric / Keystore vault unlock & offline recovery kits",
      "Foreground Peer Host Service — share phone folders over iroh P2P",
      "Single-use encrypted QR pairing, SAF picker & ExoPlayer streaming",
    ],
    fileExtensions: [".apk"],
  },
  {
    id: "linux",
    name: "Linux Desktop",
    osLabel: "Ubuntu / Debian (x64)",
    packageFormat: ".deb Package",
    defaultFilename: "aether-os-0.1.0-amd64.deb",
    requirements: "Ubuntu 22.04+ / Debian 12+ (x86_64)",
    summary: "Native Rust Desktop GUI + CLI compiled with Wayland/X11, GTK file dialogs, and embedded P2P sync.",
    highlights: [
      "Same zero-knowledge v3 crypto & Reed-Solomon RS(10,4) engine",
      "Wayland & X11 windowing with dark/light theme support",
      "Cross-device catalog sync with Windows & Android peers",
    ],
    fileExtensions: [".deb", ".appimage"],
  },
  {
    id: "macos",
    name: "macOS Universal",
    osLabel: "Apple Silicon & Intel",
    packageFormat: ".dmg Disk Image",
    defaultFilename: "aether-os-0.1.0-universal.dmg",
    requirements: "macOS 13 Ventura+ (arm64 / x86_64)",
    summary: "Universal binary desktop client with Metal-accelerated rendering and zero-config P2P vault syncing.",
    highlights: [
      "Native Apple Silicon + Intel universal app bundle",
      "Embedded iroh P2P hole-punching & TLS peer mesh",
      "Unified cloud aggregation for Drive, Dropbox, S3, R2 & B2",
    ],
    fileExtensions: [".dmg"],
  },
]

export function detectClientPlatform(userAgent: string): PlatformId {
  const ua = userAgent.toLowerCase()
  if (ua.includes("android")) return "android"
  if (ua.includes("win")) return "windows"
  if (ua.includes("mac os") || ua.includes("macintosh")) return "macos"
  if (ua.includes("linux") || ua.includes("x11")) return "linux"
  return "windows"
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return ""
  const units = ["B", "KB", "MB", "GB"]
  let val = bytes
  let idx = 0
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024
    idx += 1
  }
  return `${val.toFixed(idx === 0 ? 0 : 1)} ${units[idx]}`
}

export function matchReleaseAsset(
  assets: GithubReleaseAsset[],
  platform: PlatformInfo
): { primary?: GithubReleaseAsset; checksum?: GithubReleaseAsset } {
  let primary: GithubReleaseAsset | undefined
  for (const ext of platform.fileExtensions) {
    primary = assets.find((a) => {
      const lower = a.name.toLowerCase()
      return lower.endsWith(ext) && !lower.endsWith(".sha256")
    })
    if (primary) break
  }

  const checksum = primary
    ? assets.find((a) => {
        const lower = a.name.toLowerCase()
        const target = primary!.name.toLowerCase()
        return lower === `${target}.sha256` || (lower.includes(target) && lower.endsWith(".sha256"))
      })
    : assets.find((a) => {
        const lower = a.name.toLowerCase()
        return lower.endsWith(".sha256") && platform.fileExtensions.some((ext) => lower.includes(ext))
      })

  return { primary, checksum }
}
