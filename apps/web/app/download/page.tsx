import { MarketingShell } from "@/app/_components/marketing-page"
import { DownloadCenter } from "@/app/_components/download-center"

export const metadata = {
  title: "Download Aether-OS | Windows, Android, Linux & macOS",
  description:
    "Download Aether-OS Desktop (.msi, .deb, .dmg) and Android (.apk). Pure-Rust zero-knowledge storage with Reed-Solomon RS(10,4) sharding and embedded iroh P2P sync.",
}

export default function DownloadPage() {
  return (
    <MarketingShell>
      <DownloadCenter />
    </MarketingShell>
  )
}
