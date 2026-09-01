"use client"

import { useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { api } from "@/lib/api"
import type { Volume } from "@/lib/types"
import { VolumesTable } from "@/components/volumes/volumes-table"
import { CreateVolumeDialog } from "@/components/volumes/create-volume-dialog"
import { VolumeDrawerTesting } from "@/components/volumes/volume-drawer-testing"

import { Button } from "@/components/ui/button"
import { Plus } from "lucide-react"

export default function VaultsPage() {
  const [createOpen, setCreateOpen] = useState(false)
  const [selectedId, setSelectedId] = useState<string | null>(null)

  const { data, isLoading } = useQuery({
    queryKey: ["volumes"],
    queryFn: () => api<Volume[]>("/api/volumes"),
  })

  const enterpriseVaults = data?.filter(v => v.type === "enterprise") ?? []

  return (
    <div className="flex flex-col gap-6">
      <header className="flex items-center justify-between gap-4">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight">Enterprise Vaults</h1>
          <p className="text-sm text-muted-foreground">
            Direct 1:1 mapped storage for massive E2EE transfers without overhead.
          </p>
        </div>
        <Button onClick={() => setCreateOpen(true)}>
          <Plus className="mr-2 h-4 w-4" aria-hidden="true" />
          Create vault
        </Button>
      </header>

      <VolumesTable
        volumes={enterpriseVaults}
        isLoading={isLoading}
        onSelect={(v) => setSelectedId(v.id)}
        baseHref="/dashboard/vaults"
      />

      {/* We will need to update CreateVolumeDialog to support selecting enterprise and provider */}
      <CreateVolumeDialog open={createOpen} onOpenChange={setCreateOpen} defaultType="enterprise" />
      <VolumeDrawerTesting
        volumeId={selectedId}
        onClose={() => setSelectedId(null)}
      />
    </div>
  )
}
