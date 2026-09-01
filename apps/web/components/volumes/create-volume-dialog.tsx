"use client"

import { useState } from "react"
import { useMutation, useQueryClient, useQuery } from "@tanstack/react-query"
import { toast } from "sonner"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Textarea } from "@/components/ui/textarea"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { api } from "@/lib/api"
import { derive_master_key, random_salt, bytesToBase64 } from "@/lib/crypto/core"
import { MasterKeyModal } from "./master-key-modal"

const NAME_RE = /^[a-zA-Z0-9_-]+$/

export function CreateVolumeDialog({
  open,
  onOpenChange,
  defaultType = "standard",
}: {
  open: boolean
  onOpenChange: (v: boolean) => void
  defaultType?: "standard" | "enterprise"
}) {
  const [name, setName] = useState("")
  const [description, setDescription] = useState("")
  const [passphrase, setPassphrase] = useState("")
  const [targetProviderId, setTargetProviderId] = useState<number | "">("")
  const [error, setError] = useState<string | null>(null)
  const [masterKey, setMasterKey] = useState<string | null>(null)
  const qc = useQueryClient()

  // Fetch providers if enterprise
  const { data: providers } = useQuery({
    queryKey: ["providers"],
    queryFn: () => api<any[]>("/api/providers"),
    enabled: defaultType === "enterprise" && open,
  })

  const create = useMutation({
    mutationFn: async () => {
      if (!NAME_RE.test(name) || name.length < 1 || name.length > 255) {
        throw new Error("Name must be 1-255 chars, alphanumeric, _ or -")
      }
      if (passphrase.length < 8) throw new Error("Passphrase must be at least 8 chars")
      if (defaultType === "enterprise" && !targetProviderId) {
        throw new Error("Enterprise vaults require a pinned provider")
      }

      // Zero-knowledge: derive master key client-side, never sent to server.
      const salt = random_salt()
      const { fingerprint: fp } = await derive_master_key(passphrase, salt)
      const saltB64 = bytesToBase64(salt)

      const payload: any = {
        name,
        description,
        kdf_salt: saltB64,
        master_key_fingerprint: fp,
        type: defaultType,
      }

      if (defaultType === "enterprise") {
        payload.target_provider_id = Number(targetProviderId)
      }

      const vol = await api<{ id: string }>("/api/volumes", {
        method: "POST",
        body: JSON.stringify(payload),
      })
      
      return { vol }
    },
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["volumes"] })
      setName("")
      setDescription("")
      setPassphrase("")
      setTargetProviderId("")
      onOpenChange(false)
      toast.success(defaultType === "enterprise" ? "Enterprise Vault created" : "Volume created")
    },
    onError: (e: Error) => setError(e.message),
  })

  return (
    <>
      <Dialog open={open} onOpenChange={onOpenChange}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{defaultType === "enterprise" ? "Create Enterprise Vault" : "Create volume"}</DialogTitle>
            <DialogDescription>
              {defaultType === "enterprise" 
                ? "Direct 1:1 mapped E2EE storage. Master key is derived locally." 
                : "The master key is derived in your browser. We never see your passphrase."}
            </DialogDescription>
          </DialogHeader>

          <FieldGroup>
            <Field>
              <FieldLabel htmlFor="vol-name">Name</FieldLabel>
              <Input
                id="vol-name"
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={defaultType === "enterprise" ? "org-vault-01" : "prod-vol-01"}
                autoComplete="off"
              />
              <FieldDescription>1-255 chars. Letters, digits, underscore, hyphen.</FieldDescription>
            </Field>
            
            {defaultType === "enterprise" && (
              <Field>
                <FieldLabel htmlFor="vol-provider">Target Provider</FieldLabel>
                <select
                  id="vol-provider"
                  className="flex h-9 w-full rounded-md border border-input bg-transparent px-3 py-1 text-sm shadow-sm transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50"
                  value={targetProviderId}
                  onChange={(e) => setTargetProviderId(e.target.value ? Number(e.target.value) : "")}
                >
                  <option value="" disabled>Select a provider</option>
                  {providers?.filter(p => p.status === "healthy").map(p => (
                    <option key={p.id} value={p.id}>
                      {p.provider_type === "gdrive" ? "Google Drive" : p.provider_type === "dropbox" ? "Dropbox" : p.provider_type?.toUpperCase()} {p.bucket && `- ${p.bucket}`} (ID: {p.id})
                    </option>
                  ))}
                </select>
                <FieldDescription>The vault will map exclusively to this provider (1:1 storage, no redundancy overhead).</FieldDescription>
              </Field>
            )}
            <Field>
              <FieldLabel htmlFor="vol-desc">Description</FieldLabel>
              <Textarea
                id="vol-desc"
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                rows={2}
                placeholder="Optional"
              />
            </Field>
            <Field>
              <FieldLabel htmlFor="vol-pass">Passphrase</FieldLabel>
              <Input
                id="vol-pass"
                type="password"
                value={passphrase}
                onChange={(e) => setPassphrase(e.target.value)}
                autoComplete="new-password"
                data-lpignore="true"
              />
              <FieldDescription>
                Used to derive the volume master key via PBKDF2 + HKDF. Not stored.
              </FieldDescription>
            </Field>
            {error && <FieldError>{error}</FieldError>}
          </FieldGroup>

          <DialogFooter>
            <Button variant="ghost" onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            <Button onClick={() => create.mutate()} disabled={create.isPending}>
              {create.isPending && <Spinner className="mr-2" />}
              Create
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <MasterKeyModal
        keyB64={masterKey}
        onClose={() => setMasterKey(null)}
      />
    </>
  )
}
