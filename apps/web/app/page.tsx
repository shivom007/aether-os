import Link from "next/link"
import { MarketingShell } from "@/app/_components/marketing-page"
import { RELEASES_URL } from "@/lib/releases"
import {
  ArrowRight,
  CheckCircle2,
  Cloud,
  DatabaseZap,
  Download,
  ExternalLink,
  HardDrive,
  KeyRound,
  Laptop,
  LockKeyhole,
  Monitor,
  Network,
  QrCode,
  RefreshCw,
  ShieldCheck,
  Smartphone,
  Terminal,
} from "lucide-react"

export const metadata = {
  title: "Aether-OS | Zero-Knowledge Storage Mesh for Desktop & Android",
  description:
    "Encrypt locally in pure Rust, split with Reed-Solomon RS(10,4) erasure coding across clouds & device folders, and sync directly over embedded iroh P2P.",
}

const features = [
  {
    icon: LockKeyhole,
    title: "Zero-knowledge v3 encryption",
    body: "Argon2id passphrase derivation + per-file XChaCha20-Poly1305/AES-256-GCM encryption runs locally in pure Rust. Passphrases and plaintext never touch clouds.",
  },
  {
    icon: Network,
    title: "Embedded iroh P2P + Tailscale mesh",
    body: "Pair Desktop and Android phones via single-use QR codes. Stream and access another device's local folder anywhere over QUIC P2P — no port forwarding or VPN required.",
  },
  {
    icon: DatabaseZap,
    title: "Self-healing RS(10,4) sharding",
    body: "Spread multi-cloud vaults across Google Drive, Dropbox, S3/R2/B2, and peer folders. Use Check pieces to verify BLAKE3 digests and automatically reconstruct missing shards.",
  },
  {
    icon: Cloud,
    title: "Migrate storage live",
    body: "Move encrypted vaults cleanly between single-cloud, multi-cloud, and local device folders without re-encrypting keys or breaking folder trees.",
  },
  {
    icon: QrCode,
    title: "Recovery kits & biometric unlock",
    body: "Print or export zero-knowledge AETH-XXXX recovery sheets wrapped to your VMK, alongside OS keychain and Android BiometricPrompt unlock.",
  },
  {
    icon: HardDrive,
    title: "Native drive mount & seekable 4K",
    body: "Mount vaults directly as a drive on Windows Desktop or stream encrypted videos and audio with byte-range seeking across PC and Android.",
  },
]

const pipeline = [
  ["01", "Derive", "Argon2id derives a local Volume Master Key (VMK); per-file DEKs stay wrapped on your device."],
  ["02", "Encrypt", "Chunks are authenticated & encrypted locally in Rust before any byte touches network or disk."],
  ["03", "Shard", "Reed-Solomon Leopard SIMD splits chunks into data + parity shards across your linked providers."],
  ["04", "Sync & Stream", "Catalog snapshots sync peer-to-peer over iroh QUIC & TLS while encrypted media streams on demand."],
]

const platforms = [
  { icon: Monitor, name: "Windows", detail: "Windows 10/11 · .msi" },
  { icon: Smartphone, name: "Android", detail: "Android 8.0+ · .apk" },
  { icon: Terminal, name: "Linux", detail: "Ubuntu / Debian · .deb" },
  { icon: Laptop, name: "macOS", detail: "Universal · .dmg" },
]

const checks = [
  "Same audited Rust crypto core compiled natively for Desktop & Android JNI",
  "Pinned Ed25519 TLS + AES-256-GCM wire transport encryption between paired peers",
  "Single-use HMAC-authenticated QR pairing sessions with instant device revocation",
  "Conflict-preserving catalog convergence and zero-knowledge recovery kits",
]

const faqs = [
  {
    q: "Do Desktop and Android need Tailscale to access each other's local folders?",
    a: "No. Aether-OS embeds iroh QUIC P2P networking directly inside both apps. If Tailscale is active, it uses Tailscale first and falls back automatically to iroh hole-punching/relays whenever Tailscale is off.",
  },
  {
    q: "What happens if Google Drive, Dropbox, or one phone goes offline?",
    a: "For Multi-Cloud RS(10,4) vaults, any 10 of 14 shards reconstruct the file even if multiple providers are offline — and Check pieces heals missing shards automatically once back. Single-cloud (Enterprise 1+0) vaults keep everything intact on their chosen provider.",
  },
  {
    q: "Can I move an existing vault from my phone or PC folder into Google Drive / Multi-Cloud?",
    a: "Yes. Open the vault menu and choose Migrate storage to move encrypted chunks between providers or upgrade from 1+0 single provider to K+M multi-cloud without re-uploading plaintext manually.",
  },
  {
    q: "What if I forget my vault passphrase?",
    a: "Aether-OS cannot reset or decrypt your passphrase. If you generated a zero-knowledge Recovery Kit (AETH-XXXX-...) from the vault menu beforehand, you can unlock and restore access with that printed or saved key.",
  },
]

export default function HomePage() {
  return (
    <MarketingShell>
      <section className="relative z-10 mx-auto grid min-h-[calc(100vh-4rem)] max-w-7xl items-center gap-10 px-5 py-16 sm:px-8 lg:grid-cols-[1.05fr_0.95fr] lg:py-20">
        <div>
          <p className="mb-5 inline-flex rounded border border-emerald-300/25 bg-emerald-300/10 px-3 py-1 text-xs uppercase tracking-[0.24em] text-emerald-200">
            Desktop &amp; Android · Embedded iroh P2P Mesh
          </p>
          <h1 className="max-w-4xl text-5xl font-semibold tracking-tight text-white sm:text-6xl lg:text-7xl">
            Your files. Your keys. Every device &amp; cloud.
          </h1>
          <p className="mt-6 max-w-2xl text-base leading-8 text-slate-400 sm:text-lg">
            Aether-OS unifies Google Drive, Dropbox, S3/R2/B2, and your own PC &amp; Android folders into one encrypted, self-healing storage mesh — written in pure Rust.
          </p>
          <div className="mt-8 flex flex-wrap gap-3">
            <Link
              href="/download"
              className="inline-flex items-center gap-2 rounded bg-emerald-300 px-6 py-3 text-sm font-semibold text-slate-950 hover:bg-emerald-200"
            >
              <Download className="size-4" /> Download Apps
            </Link>
            <a
              href={RELEASES_URL}
              target="_blank"
              rel="noreferrer"
              className="inline-flex items-center gap-2 rounded border border-slate-700 px-5 py-3 text-sm font-semibold text-slate-200 hover:border-sky-300 hover:text-sky-200"
            >
              GitHub Releases <ExternalLink className="size-4" />
            </a>
          </div>
          <dl className="mt-10 grid max-w-2xl grid-cols-3 gap-3">
            <div className="border-l border-emerald-300/30 pl-4">
              <dt className="text-2xl font-semibold text-emerald-200">v3</dt>
              <dd className="text-xs uppercase tracking-[0.18em] text-slate-500">Zero-knowledge core</dd>
            </div>
            <div className="border-l border-sky-300/30 pl-4">
              <dt className="text-2xl font-semibold text-sky-200">RS(10,4)</dt>
              <dd className="text-xs uppercase tracking-[0.18em] text-slate-500">Self-healing shards</dd>
            </div>
            <div className="border-l border-violet-300/30 pl-4">
              <dt className="text-2xl font-semibold text-violet-200">iroh P2P</dt>
              <dd className="text-xs uppercase tracking-[0.18em] text-slate-500">Direct QUIC sync</dd>
            </div>
          </dl>
        </div>

        <div className="relative">
          <div className="absolute -inset-4 rounded-full border border-emerald-300/10" />
          <div className="relative overflow-hidden rounded-lg border border-slate-800 bg-slate-950/80 shadow-2xl shadow-emerald-950/30">
            <div className="flex items-center justify-between border-b border-slate-800 bg-slate-900/80 px-4 py-3">
              <div className="flex gap-2">
                <span className="size-3 rounded-full bg-red-400" />
                <span className="size-3 rounded-full bg-yellow-300" />
                <span className="size-3 rounded-full bg-emerald-300" />
              </div>
              <span className="text-xs uppercase tracking-[0.2em] text-slate-500">live mesh topology</span>
            </div>
            <div className="grid gap-5 p-5 sm:p-7">
              <div className="grid grid-cols-2 gap-3">
                <div className="rounded border border-emerald-300/20 bg-emerald-300/10 p-3.5">
                  <div className="flex items-center gap-2.5">
                    <Monitor className="size-4 text-emerald-200" />
                    <div>
                      <p className="text-xs font-semibold text-white">Desktop Rust App</p>
                      <p className="text-[11px] text-slate-400">Drive mount · Local disk</p>
                    </div>
                  </div>
                </div>
                <div className="rounded border border-sky-300/20 bg-sky-300/10 p-3.5">
                  <div className="flex items-center gap-2.5">
                    <Smartphone className="size-4 text-sky-200" />
                    <div>
                      <p className="text-xs font-semibold text-white">Android JNI App</p>
                      <p className="text-[11px] text-slate-400">iroh Peer Host · Biometric</p>
                    </div>
                  </div>
                </div>
              </div>
              <div className="flex items-center justify-between rounded border border-slate-800 bg-slate-900/80 px-4 py-2.5 text-xs">
                <span className="inline-flex items-center gap-2 text-emerald-200">
                  <KeyRound className="size-3.5" /> Local VMK + Wrapped DEKs
                </span>
                <span className="inline-flex items-center gap-1.5 font-mono text-[11px] text-sky-200">
                  <RefreshCw className="size-3" /> iroh / TLS Sync
                </span>
              </div>
              <div className="grid grid-cols-2 gap-3">
                {["chunk_0", "chunk_1"].map((chunk, index) => (
                  <div key={chunk} className="rounded border border-slate-800 bg-slate-900/70 p-3">
                    <p className="text-xs uppercase tracking-[0.18em] text-slate-500">{chunk}</p>
                    <div className="mt-3 grid grid-cols-7 gap-1">
                      {Array.from({ length: 14 }).map((_, shard) => (
                        <span
                          key={shard}
                          className={`h-5 rounded-sm ${shard < 10 ? "bg-sky-300/70" : "bg-emerald-300/80"}`}
                          title={`chunk ${index} shard ${shard}`}
                        />
                      ))}
                    </div>
                  </div>
                ))}
              </div>
              <div className="grid grid-cols-4 gap-2 text-center text-[11px] text-slate-400">
                <div className="rounded border border-slate-800 bg-slate-900/50 p-2.5">Drive</div>
                <div className="rounded border border-slate-800 bg-slate-900/50 p-2.5">Dropbox</div>
                <div className="rounded border border-slate-800 bg-slate-900/50 p-2.5">S3 / R2 / B2</div>
                <div className="rounded border border-slate-800 bg-slate-900/50 p-2.5">Peer Disks</div>
              </div>
            </div>
          </div>
        </div>
      </section>

      {/* Platform Strip */}
      <section className="relative z-10 border-t border-slate-800/80 bg-[#070a0e]">
        <div className="mx-auto flex max-w-7xl flex-col gap-4 px-5 py-6 sm:px-8 lg:flex-row lg:items-center lg:justify-between">
          <div className="flex items-center gap-2 text-xs uppercase tracking-[0.22em] text-emerald-300">
            <Download className="size-4" /> Native Clients Available
          </div>
          <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
            {platforms.map((p) => (
              <Link
                key={p.name}
                href="/download"
                className="flex items-center gap-2.5 rounded border border-slate-800 bg-slate-950/70 px-3.5 py-2 text-xs transition hover:border-emerald-300/40"
              >
                <p.icon className="size-4 text-emerald-300" />
                <div>
                  <p className="font-semibold text-white">{p.name}</p>
                  <p className="text-[11px] text-slate-400">{p.detail}</p>
                </div>
              </Link>
            ))}
          </div>
        </div>
      </section>

      <section id="pipeline" className="relative z-10 border-y border-slate-800 bg-slate-950/50 py-20">
        <div className="mx-auto max-w-7xl px-5 sm:px-8">
          <div className="max-w-2xl">
            <p className="text-xs uppercase tracking-[0.24em] text-emerald-300">Pipeline</p>
            <h2 className="mt-3 text-3xl font-semibold text-white sm:text-4xl">
              One Rust encryption &amp; sharding pipeline across every platform.
            </h2>
          </div>
          <div className="mt-10 grid gap-px overflow-hidden rounded-lg border border-slate-800 bg-slate-800 md:grid-cols-4">
            {pipeline.map(([num, title, body]) => (
              <article key={num} className="bg-[#080b0f] p-6">
                <p className="text-xs font-semibold text-emerald-300">[{num}]</p>
                <h3 className="mt-4 text-lg font-semibold text-white">{title}</h3>
                <p className="mt-3 text-sm leading-7 text-slate-400">{body}</p>
              </article>
            ))}
          </div>
        </div>
      </section>

      <section id="features" className="relative z-10 mx-auto max-w-7xl px-5 py-20 sm:px-8">
        <div className="flex flex-col justify-between gap-5 md:flex-row md:items-end">
          <div>
            <p className="text-xs uppercase tracking-[0.24em] text-emerald-300">Capabilities</p>
            <h2 className="mt-3 max-w-2xl text-3xl font-semibold text-white sm:text-4xl">
              Built for storage sovereignty, not another closed silo.
            </h2>
          </div>
          <Link href="/download" className="inline-flex items-center gap-2 text-sm font-medium text-emerald-300 hover:text-emerald-200">
            Get Desktop &amp; Android <ArrowRight className="size-4" />
          </Link>
        </div>
        <div className="mt-10 grid gap-4 md:grid-cols-2 lg:grid-cols-3">
          {features.map((feature) => (
            <article key={feature.title} className="rounded-lg border border-slate-800 bg-slate-950/70 p-6">
              <feature.icon className="size-6 text-emerald-300" />
              <h3 className="mt-5 text-xl font-semibold text-white">{feature.title}</h3>
              <p className="mt-3 text-sm leading-7 text-slate-400">{feature.body}</p>
            </article>
          ))}
        </div>
      </section>

      <section id="security" className="relative z-10 border-y border-slate-800 bg-[#080b0f] py-20">
        <div className="mx-auto grid max-w-7xl gap-10 px-5 sm:px-8 lg:grid-cols-[0.9fr_1.1fr]">
          <div>
            <p className="text-xs uppercase tracking-[0.24em] text-emerald-300">Security posture</p>
            <h2 className="mt-3 text-3xl font-semibold text-white sm:text-4xl">The defaults should be boringly strict.</h2>
            <p className="mt-5 text-sm leading-7 text-slate-400">
              Both Aether Desktop and Aether Android execute the same audited Rust core. Secrets remain encrypted at rest with OS keychains, and peer transfers authenticate every shard and catalog message.
            </p>
          </div>
          <div className="grid gap-3">
            {checks.map((check) => (
              <div key={check} className="flex items-start gap-3 rounded border border-slate-800 bg-slate-950/70 p-4">
                <CheckCircle2 className="mt-0.5 size-5 shrink-0 text-emerald-300" />
                <span className="text-sm text-slate-300">{check}</span>
              </div>
            ))}
          </div>
        </div>
      </section>

      <section id="faq" className="relative z-10 mx-auto max-w-4xl px-5 py-20 sm:px-8">
        <p className="text-xs uppercase tracking-[0.24em] text-emerald-300">FAQ</p>
        <h2 className="mt-3 text-3xl font-semibold text-white sm:text-4xl">Common questions</h2>
        <div className="mt-8 divide-y divide-slate-800 rounded-lg border border-slate-800 bg-slate-950/70">
          {faqs.map((faq) => (
            <details key={faq.q} className="group p-5">
              <summary className="flex cursor-pointer list-none items-center justify-between gap-4 text-base font-medium text-white">
                {faq.q}
                <span className="text-emerald-300 transition group-open:rotate-90">+</span>
              </summary>
              <p className="mt-4 text-sm leading-7 text-slate-400">{faq.a}</p>
            </details>
          ))}
        </div>
      </section>

      <section className="relative z-10 mx-auto max-w-7xl px-5 pb-20 sm:px-8">
        <div className="rounded-lg border border-emerald-300/20 bg-emerald-300/10 p-8 sm:p-10">
          <div className="grid gap-8 md:grid-cols-[1fr_auto] md:items-center">
            <div>
              <ShieldCheck className="mb-5 size-8 text-emerald-300" />
              <h2 className="text-3xl font-semibold text-white">Install Aether-OS on your devices</h2>
              <p className="mt-3 max-w-2xl text-sm leading-7 text-slate-300">
                Download the signed Windows Desktop installer, Android APK, Linux package, or macOS Universal image and link your clouds and folders in minutes.
              </p>
            </div>
            <Link href="/download" className="inline-flex items-center justify-center gap-2 rounded bg-emerald-300 px-6 py-3 text-sm font-semibold text-slate-950 hover:bg-emerald-200">
              <Download className="size-4" /> Download Apps
            </Link>
          </div>
        </div>
      </section>
    </MarketingShell>
  )
}
