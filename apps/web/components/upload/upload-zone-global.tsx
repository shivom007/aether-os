"use client"

import { useCallback } from "react"
import { useDropzone } from "react-dropzone"
import { Upload as UploadIcon, X } from "lucide-react"
import { toast } from "sonner"
import { Button } from "@/components/ui/button"
import { Progress } from "@/components/ui/progress"
import { api } from "@/lib/api"
import { derive_chunk_key, derive_master_key, encrypt_chunk, fromB64 } from "@/lib/crypto/core"
import { derive_chunk_key_v2, derive_master_key_v2, encrypt_chunk_v2 } from "@/lib/crypto/core-v2"
import { generateEncryptedThumbnail } from "@/lib/crypto/thumbnail"
import { usePassphrasePrompt } from "@/components/providers/passphrase-prompt-provider"
import { encodeShards } from "@/lib/erasure"
import type { ChunkAllocationResponse } from "@/lib/shards"
import type { Inode, MediaMetadata } from "@/lib/types"
import { useUploadStore } from "@/lib/store/upload-store"
import { globalUploadQueue } from "@/lib/utils/async-queue"
import {
  incompatibleAudioMessage,
  prepareUploadFiles,
} from "@/lib/media/upload-preflight"
import { isLikelyVideoFile } from "@/lib/media/probe"

export interface UploadZoneGlobalProps {
  volumeId: string
  parentId?: string | null
  kdfSalt: string | null // base64
  engine?: "v1" | "v2"
  volumeType?: "standard" | "enterprise"
  onUploadComplete?: (inodeId: string) => void
}

export function UploadZoneGlobal(props: UploadZoneGlobalProps) {
  const { volumeId, parentId = null, kdfSalt, engine = "v1", onUploadComplete, volumeType } = props;
  const { requestPassphrase } = usePassphrasePrompt()
  const { files, addFiles, updateFile, abortFile } = useUploadStore()
  
  // Filter files that belong to this volume
  const volumeFiles = Object.values(files).filter(f => f.volumeId === volumeId)

  // This runs completely independently of the React lifecycle!
  const processFile = async (
    file: File,
    fileId: string,
    abort: AbortController,
    masterKey: CryptoKey,
    vId: string,
    mediaMetadata: MediaMetadata | null,
    isVideo: boolean,
    mimeType: string,
  ) => {
    updateFile(fileId, { status: "encrypting" })

    let inodeId: string | undefined;
    try {
      const fingerprintStr = `${vId}:${file.name}:${file.size}:${file.lastModified}`;
      const hashBuffer = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(fingerprintStr));
      const fingerprint = Array.from(new Uint8Array(hashBuffer)).map(b => b.toString(16).padStart(2, '0')).join('');

      const thumbnail_b64 = await generateEncryptedThumbnail(file, masterKey, vId)
      
      const inode = await api<Inode & { completedChunks?: number[] }>("/api/inodes", {
        method: "POST",
          body: JSON.stringify({
            volume_id: vId,
            parent_id: parentId,
            name: file.name,
          kind: "file",
          size_bytes: file.size,
          mime_type: mimeType,
          media_metadata: mediaMetadata,
          thumbnail: thumbnail_b64 || undefined,
          fingerprint: fingerprint,
        }),
        signal: abort.signal,
      })
      inodeId = inode.id
      updateFile(fileId, { status: "uploading", inodeId: inode.id })

      // Determine dynamic chunk size
      let dynamicChunkSize = isVideo ? (5 * 1024 * 1024) : Math.max(1, file.size)
      
      try {
        const [vol, providers] = await Promise.all([
          api<any>(`/api/volumes/${vId}`),
          api<any[]>('/api/providers')
        ]);
        
        if (vol && vol.type === "enterprise") {
          const provider = providers.find(p => String(p.id) === String(vol.targetProviderId));
          if (provider) {
            const providerType = provider.provider_type;
            if (providerType === "gdrive") {
              dynamicChunkSize = 64 * 1024 * 1024;
            } else if (providerType === "dropbox") {
              dynamicChunkSize = 32 * 1024 * 1024;
            } else if (providerType === "s3" || providerType === "b2" || providerType === "azure") {
              dynamicChunkSize = 16 * 1024 * 1024;
            } else {
              dynamicChunkSize = 64 * 1024 * 1024;
            }
          } else {
            dynamicChunkSize = 64 * 1024 * 1024; // Default safe max chunk
          }
        } else {
          // Standard volume fallback to prevent RAM crashes on large files
          if (!isVideo && file.size > 20 * 1024 * 1024) {
            dynamicChunkSize = 10 * 1024 * 1024; // 10MB chunks for standard large files
          }
        }
      } catch (err) {
        console.warn("Failed to fetch volume/provider for chunk strategy, using defaults", err)
        if (file.size > 20 * 1024 * 1024) dynamicChunkSize = 10 * 1024 * 1024;
      }

      const totalChunks = Math.max(1, Math.ceil(file.size / dynamicChunkSize))
      
      let globalCompletedShards = 0;
      let totalShardsPerChunk = 0;
      
      updateFile(fileId, { uploaded: 0, total: totalChunks * 4 }) // Temporary guess for total
      
      const processChunk = async (i: number) => {
        if (abort.signal.aborted) throw new Error("cancelled")
        if (inode.completedChunks?.includes(i)) {
          return; // Skip this chunk, it's already uploaded!
        }

        const start = i * dynamicChunkSize
        const end = Math.min(start + dynamicChunkSize, file.size)
        const slice = new Uint8Array(await file.slice(start, end).arrayBuffer())
        const isV2 = engine === "v2"
        let body: Uint8Array
        if (isV2) {
          const saltBytes = fromB64(kdfSalt!)
          const { chunkKey, nonce } = await derive_chunk_key_v2(masterKey, saltBytes, vId, i)
          const aadString = `aether:v2:${vId}:${i}:${totalChunks}`
          const aad = new TextEncoder().encode(aadString)
          const ciphertext = await encrypt_chunk_v2(slice, chunkKey, nonce, aad)
          slice.fill(0)
          body = ciphertext
        } else {
          const chunkKey = await derive_chunk_key(masterKey, vId, i)
          const { iv, ciphertext } = await encrypt_chunk(slice, chunkKey)
          slice.fill(0)
          body = new Uint8Array(iv.length + ciphertext.length)
          body.set(iv, 0)
          body.set(ciphertext, iv.length)
        }

        const { allocation } = await api<ChunkAllocationResponse>(`/api/jobs/chunk`, {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "X-Aether-Inode-Id": inode.id,
            "X-Aether-Version-Id": (inode as any).versionId || "",
            "X-Aether-Chunk-Index": String(i),
            "X-Aether-Chunk-Size": String(body.length),
          },
          signal: abort.signal,
        })

        let encoded: { shards: Uint8Array[] }
        if (allocation.dataShards === 1 && allocation.parityShards === 0) {
          encoded = { shards: [body] }
        } else {
          encoded = await encodeShards(body, allocation.dataShards, allocation.parityShards)
        }

        const uploadPromises: Promise<void>[] = [];
        const totalShards = allocation.allocations.length;
        
        if (totalShardsPerChunk === 0) {
            totalShardsPerChunk = totalShards;
            updateFile(fileId, { total: totalChunks * totalShardsPerChunk });
            if (inode.completedChunks && inode.completedChunks.length > 0) {
                globalCompletedShards = inode.completedChunks.length * totalShardsPerChunk;
                updateFile(fileId, { uploaded: globalCompletedShards });
            }
        }

        for (let idxShard = 0; idxShard < totalShards; idxShard++) {
          const shard = allocation.allocations[idxShard];
          if (idxShard >= encoded.shards.length) continue;

          const uploadWithRetry = async (attempt = 1): Promise<void> => {
            if (abort.signal.aborted) throw new Error("cancelled");

            const formData = new FormData();
            formData.append("shardId", String(shard.shardId));
            formData.append("file", new Blob([encoded.shards[idxShard] as any]), `shard_${i}_${idxShard}`);

            try {
              const res = await fetch(`/api/jobs/shard`, {
                method: "POST",
                body: formData,
                signal: abort.signal,
              });

              if (!res.ok) {
                const errText = await res.text().catch(() => "Upload failed");
                throw new Error(`Shard ${idxShard} upload failed: ${errText}`);
              }

              globalCompletedShards++;
              updateFile(fileId, { uploaded: globalCompletedShards });
            } catch (err: any) {
              if (err.name === 'AbortError' || err.message === 'cancelled') throw err;
              if (attempt < 3) {
                await new Promise(r => setTimeout(r, attempt * 1000));
                return uploadWithRetry(attempt + 1);
              }
              throw err;
            }
          };

          uploadPromises.push(uploadWithRetry());
        }

        await Promise.all(uploadPromises);
      }

      // Sliding Window Concurrency
      const MAX_CHUNK_CONCURRENCY = props.volumeType === "enterprise" ? 3 : 1; 
      // Note: Standard volumes upload 14 shards concurrently per chunk, so we keep them at 1 chunk to avoid 42 concurrent connections.
      // Enterprise volumes upload 1 shard per chunk, so we can safely process 3 chunks concurrently.

      const activeUploads: Promise<void>[] = [];
      
      for (let i = 0; i < totalChunks; i++) {
        if (abort.signal.aborted) throw new Error("cancelled")
        
        const p = processChunk(i).then(() => {
          activeUploads.splice(activeUploads.indexOf(p), 1);
        });
        
        activeUploads.push(p);
        
        if (activeUploads.length >= MAX_CHUNK_CONCURRENCY) {
          await Promise.race(activeUploads);
        }
      }
      
      await Promise.all(activeUploads);

      updateFile(fileId, { status: "complete" })
      // Call complete callback via window to avoid closure stale state
      window.dispatchEvent(new CustomEvent('aether-upload-complete', { detail: { volumeId: vId } }))
      toast.success(`${file.name} encrypted and uploaded`)
      if (inodeId) onUploadComplete?.(inodeId)
    } catch (e) {
      abort.abort();
      const msg = e instanceof Error ? e.message : "Upload failed"
      
      if (inodeId) {
        api(`/api/inodes/${inodeId}`, { method: "DELETE" }).catch(err => console.error("Cleanup failed:", err))
      }

      updateFile(fileId, { status: msg === "cancelled" ? "cancelled" : "error" })
      if (msg !== "cancelled") toast.error(msg)
    }
  }

  const onDrop = useCallback(
    async (acceptedFiles: File[]) => {
      if (!kdfSalt) {
        toast.error("Volume has no KDF salt set")
        return
      }

      const validFiles: File[] = []
      for (const f of acceptedFiles) {
        const isVideo = isLikelyVideoFile(f)
        let maxSize = isVideo ? (1024 * 1024 * 1024) : (100 * 1024 * 1024) 
        
        if (props.volumeType === "enterprise") {
          maxSize = 50 * 1024 * 1024 * 1024; // 50 GB limit for enterprise
        } else {
          maxSize = 5 * 1024 * 1024 * 1024; // 5 GB limit for standard since we now have dynamic chunking
        }

        if (f.size > maxSize) {
          const limitStr = props.volumeType === "enterprise" ? "50GB" : "5GB"
          toast.error(`File ${f.name} exceeds the ${limitStr} limit.`)
        } else {
          validFiles.push(f)
        }
      }

      if (validFiles.length === 0) return;
      const preparedFiles = await prepareUploadFiles(validFiles)
      for (const prepared of preparedFiles) {
        const warning = incompatibleAudioMessage(prepared)
        if (warning) toast.warning(warning, { duration: 10_000 })
      }

      let pass = ""
      try {
        pass = await requestPassphrase("Upload Files", `Enter passphrase for volume to encrypt ${validFiles.length} file(s).`)
      } catch (err) {
        return 
      }

      const { masterKey } = await derive_master_key_v2(pass, fromB64(kdfSalt))
      pass = ""

      const newFiles = preparedFiles.map(({ file }) => ({
        id: crypto.randomUUID(),
        name: file.name,
        total: 1, 
        uploaded: 0,
        status: "queued" as const,
        abort: new AbortController(),
        volumeId: volumeId
      }))

      addFiles(newFiles)
      
      for (let i = 0; i < preparedFiles.length; i++) {
        const fileData = newFiles[i]
        const prepared = preparedFiles[i]
        // DO NOT await here! Let them run in the background unattached to React's lifecycle!
        globalUploadQueue.add(() => 
          processFile(
            prepared.file,
            fileData.id,
            fileData.abort,
            masterKey,
            volumeId,
            prepared.mediaMetadata,
            prepared.isVideo,
            prepared.mimeType,
          )
        ).catch(console.error)
      }
    },
    [volumeId, parentId, kdfSalt, requestPassphrase, addFiles] // no dependency on processFile to avoid stale closures
  )

  const { getRootProps, getInputProps, isDragActive } = useDropzone({ onDrop })

  return (
    <div className="flex flex-col gap-3">
      <div
        {...getRootProps()}
        className={`flex flex-col items-center justify-center gap-2 rounded-lg border-2 border-dashed p-6 text-center transition-colors ${
          isDragActive ? "border-primary bg-primary/5" : "border-border hover:border-primary/50"
        }`}
      >
        <input {...getInputProps()} />
        <UploadIcon className="h-6 w-6 text-muted-foreground" aria-hidden="true" />
        <p className="text-sm font-medium">
          {isDragActive ? "Drop files to encrypt" : "Drop files or click to browse (Global)"}
        </p>
        <p className="text-xs text-muted-foreground">
          1 MB chunks. Encrypted client-side with AES-256-GCM.
        </p>
      </div>

      {volumeFiles.length > 0 && (
        <ul className="flex flex-col gap-2">
          {volumeFiles.map((f) => (
            <li key={f.id} className="flex flex-col gap-1 rounded-md border bg-card p-2">
              <div className="flex items-center justify-between gap-2">
                <span className="truncate text-sm font-medium">{f.name}</span>
                <div className="flex items-center gap-2">
                  <span className="text-xs text-muted-foreground capitalize">
                    {f.uploaded}/{f.total} {f.status}
                  </span>
                  {(f.status === "uploading" || f.status === "encrypting" || f.status === "queued") && (
                    <Button size="sm" variant="ghost" onClick={() => abortFile(f.id)}>
                      <X className="h-3 w-3" aria-hidden="true" />
                      <span className="sr-only">Cancel</span>
                    </Button>
                  )}
                </div>
              </div>
              <Progress value={f.total > 0 ? (f.uploaded / f.total) * 100 : 0} />
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}
