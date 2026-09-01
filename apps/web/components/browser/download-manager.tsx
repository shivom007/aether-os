"use client"

import { useEffect, useRef } from "react"
import { toast } from "sonner"
import { X, Download as DownloadIcon, FileIcon } from "lucide-react"
import { Button } from "@/components/ui/button"
import { Progress } from "@/components/ui/progress"
import { useDownloadStore } from "@/stores/download-store"
import { api } from "@/lib/api"
import { derive_chunk_key, decrypt_chunk } from "@/lib/crypto/core"
import { derive_chunk_key_v2, decrypt_chunk_v2, fromB64 } from "@/lib/crypto/core-v2"
import { reconstructShards, fetchMinimumShards, DEFAULT_DATA_SHARDS as DATA_SHARDS } from "@/lib/erasure"
import type { Inode, PhysicalChunk } from "@/lib/types"

export function DownloadManager() {
  const queue = useDownloadStore((s) => s.queue)
  const updateTask = useDownloadStore((s) => s.updateTask)
  const remove = useDownloadStore((s) => s.remove)
  const clearCompleted = useDownloadStore((s) => s.clearCompleted)
  
  const isProcessing = useRef(false)

  useEffect(() => {
    const processQueue = async () => {
      if (isProcessing.current) return
      
      const nextTask = queue.find((t) => t.status === "queued")
      if (!nextTask) return

      isProcessing.current = true
      updateTask(nextTask.id, { status: "downloading", progress: 0 })

      try {
        const { chunks } = await api<{ inode: Inode; chunks: PhysicalChunk[] }>(`/api/inodes/${nextTask.inode.id}`)
        if (!chunks || chunks.length === 0) {
          throw new Error("No chunks available to download")
        }

        const masterKey = nextTask.masterKey
        
        const chunksMap = new Map<number, PhysicalChunk[]>()
        for (const c of chunks) {
          if (!chunksMap.has(c.chunk_index)) {
            chunksMap.set(c.chunk_index, [])
          }
          chunksMap.get(c.chunk_index)!.push(c)
        }

        const totalChunks = chunksMap.size
        const chunkData: Uint8Array[] = []
        
        let dynamicChunkSize = nextTask.inode.mime_type?.startsWith("video/") ? (5 * 1024 * 1024) : Math.max(1, nextTask.inode.size_bytes)
        try {
          const vol = await api<any>(`/api/volumes/${nextTask.volumeId}`);
          if (vol && vol.type === "enterprise") {
             const providers = await api<any[]>('/api/providers');
             const provider = providers.find(p => String(p.id) === String(vol.targetProviderId));
             if (provider) {
               if (provider.provider_type === "gdrive") dynamicChunkSize = 64 * 1024 * 1024;
               else if (provider.provider_type === "dropbox") dynamicChunkSize = 32 * 1024 * 1024;
               else if (["s3", "b2", "azure"].includes(provider.provider_type)) dynamicChunkSize = 16 * 1024 * 1024;
               else dynamicChunkSize = 64 * 1024 * 1024;
             } else {
               dynamicChunkSize = 64 * 1024 * 1024;
             }
          } else {
             if (!nextTask.inode.mime_type?.startsWith("video/") && nextTask.inode.size_bytes > 20 * 1024 * 1024) {
               dynamicChunkSize = 10 * 1024 * 1024;
             }
          }
        } catch (e) {
             if (!nextTask.inode.mime_type?.startsWith("video/") && nextTask.inode.size_bytes > 20 * 1024 * 1024) {
               dynamicChunkSize = 10 * 1024 * 1024;
             }
        }

        let globalTotalShards = 0
        for (let i = 0; i < totalChunks; i++) {
          const chunkShards = chunksMap.get(i)
          if (chunkShards && chunkShards.length > 0) {
            globalTotalShards += chunkShards.length
          }
        }

        let globalDownloadedBytes = 0
        const globalTotalBytes = nextTask.inode.size_bytes + (totalChunks * DATA_SHARDS * 28)

        // Attempt to get a direct disk stream to avoid RAM crashes on massive files
        let fileStream: any = null
        if ('showSaveFilePicker' in window) {
          try {
            const handle = await (window as any).showSaveFilePicker({
              suggestedName: nextTask.inode.name
            })
            fileStream = await handle.createWritable()
          } catch (e: any) {
            if (e.name === 'AbortError') throw new Error("cancelled")
            // Fallback to memory blob if user denied or API failed
          }
        }
        const fetchChunkNetwork = async (chunkIndex: number) => {
          const chunkShards = chunksMap.get(chunkIndex)
          if (!chunkShards || chunkShards.length === 0) throw new Error(`Chunk ${chunkIndex} missing from DB`)
          
          const dataShards = chunkShards[0].data_shards || DATA_SHARDS
          const parityShards = chunkShards[0].parity_shards || (chunkShards.length - dataShards)

          const fetchedShards = await fetchMinimumShards(
            chunkShards,
            async (shardId, signal) => {
              const res = await fetch(`/api/shards/${shardId}`, { signal })
              if (!res.ok) throw new Error("Shard fetch failed")
              
              if (res.body) {
                const reader = res.body.getReader()
                const chunks: Uint8Array[] = []
                let receivedLength = 0
                
                let lastUpdate = Date.now()
                while (true) {
                  const { done, value } = await reader.read()
                  if (done) break
                  if (value) {
                    chunks.push(value)
                    receivedLength += value.length
                    globalDownloadedBytes += value.length
                    
                    if (Date.now() - lastUpdate > 50) {
                      lastUpdate = Date.now()
                      updateTask(nextTask.id, { 
                        progress: Math.min(99, (globalDownloadedBytes / globalTotalBytes) * 100)
                      })
                    }
                  }
                }
                
                const fullBuffer = new Uint8Array(receivedLength)
                let position = 0
                for (const c of chunks) {
                  fullBuffer.set(c, position)
                  position += c.length
                }
                return fullBuffer
              }
              
              const buffer = await res.arrayBuffer()
              globalDownloadedBytes += buffer.byteLength
              updateTask(nextTask.id, { 
                progress: Math.min(99, (globalDownloadedBytes / globalTotalBytes) * 100)
              })
              return new Uint8Array(buffer)
            },
            () => {}, dataShards, parityShards
          )
          
          return { fetchedShards, dataShards, parityShards }
        }

        const decryptChunkData = async (chunkIndex: number, fetchedShards: any, dataShards: number, parityShards: number) => {
          const isLastChunk = chunkIndex === totalChunks - 1
          
          let unencryptedSize = dynamicChunkSize
          if (isLastChunk) {
            if (nextTask.inode.size_bytes === 0) {
              unencryptedSize = 0
            } else if (nextTask.inode.size_bytes % dynamicChunkSize !== 0) {
              unencryptedSize = nextTask.inode.size_bytes % dynamicChunkSize
            }
          }
          
          const isV2 = nextTask.engine === "v2"
          let originalSize = unencryptedSize + 16
          if (!isV2) originalSize += 12
          
          let reconstructed: Uint8Array
          if (dataShards === 1 && parityShards === 0) {
            const firstShardData = Object.values(fetchedShards)[0] as ArrayBuffer
            if (!firstShardData) throw new Error("Missing single shard data")
            reconstructed = new Uint8Array(firstShardData).slice(0, originalSize)
          } else {
            reconstructed = await reconstructShards(fetchedShards, originalSize, dataShards, parityShards)
          }

          let plaintext: Uint8Array
          if (isV2) {
            const saltBytes = fromB64(nextTask.kdfSalt)
            const { chunkKey, nonce } = await derive_chunk_key_v2(masterKey, saltBytes, nextTask.volumeId, chunkIndex)
            const aadString = `aether:v2:${nextTask.volumeId}:${chunkIndex}:${totalChunks}`
            const aad = new TextEncoder().encode(aadString)
            plaintext = await decrypt_chunk_v2(reconstructed, chunkKey, nonce, aad)
          } else {
            const iv = reconstructed.slice(0, 12)
            const ciphertext = reconstructed.slice(12)
            const chunkKey = await derive_chunk_key(masterKey, nextTask.volumeId, chunkIndex)
            plaintext = await decrypt_chunk(ciphertext, iv, chunkKey)
          }
          
          return plaintext
        }

        // The True Pipeline Loop: Network and CPU run completely concurrently with Sliding Window
        const MAX_CONCURRENCY = 3; // Safe limit to avoid rate-limiting and OOM
        const fetchPromises: Promise<any>[] = [];
        
        // Pre-fill the initial sliding window
        for (let i = 0; i < Math.min(MAX_CONCURRENCY, totalChunks); i++) {
          fetchPromises.push(fetchChunkNetwork(i));
        }
        
        for (let i = 0; i < totalChunks; i++) {
          // 1. Wait for network download of Chunk i to maintain strict disk ordering
          const networkResult = await fetchPromises[i];
          if (!networkResult) break;
          
          // 2. As soon as Chunk i finishes, shift the window and kick off the next chunk
          const nextIndexToStart = i + MAX_CONCURRENCY;
          if (nextIndexToStart < totalChunks) {
            fetchPromises.push(fetchChunkNetwork(nextIndexToStart));
          }

          // 3. Hand Chunk i to the CPU for decryption (blocks this loop, but background network continues!)
          const plaintext = await decryptChunkData(i, networkResult.fetchedShards, networkResult.dataShards, networkResult.parityShards);

          // 4. Stream sequentially to disk
          if (fileStream) {
            await fileStream.write(plaintext)
            plaintext.fill(0) // Wipe from RAM
          } else {
            chunkData.push(plaintext)
          }
        }

        if (fileStream) {
          await fileStream.close()
        } else {
          // Memory fallback
          const mime = nextTask.inode.mime_type || "application/octet-stream"
          const blob = new Blob(chunkData as any[], { type: mime })
          chunkData.forEach(c => c.fill(0))
          const url = URL.createObjectURL(blob)
          const a = document.createElement("a")
          a.href = url
          a.download = nextTask.inode.name
          document.body.appendChild(a)
          a.click()
          document.body.removeChild(a)
          setTimeout(() => URL.revokeObjectURL(url), 2000)
        }

        toast.success(`${nextTask.inode.name} downloaded`)
        updateTask(nextTask.id, { status: "complete", progress: 100 })
      } catch (err) {
        console.error(err)
        const msg = (err as Error).message
        toast.error(`Download failed: ${msg}`)
        updateTask(nextTask.id, { status: "error", error: msg })
      } finally {
        isProcessing.current = false
      }
    }

    processQueue()
  }, [queue, updateTask])

  if (queue.length === 0) return null

  const activeCount = queue.filter(t => t.status === "downloading" || t.status === "queued").length

  return (
    <div className="w-80 rounded-lg border bg-card shadow-lg flex flex-col overflow-hidden max-h-96">
      <div className="flex items-center justify-between bg-muted/50 px-3 py-2 border-b">
        <span className="text-sm font-medium flex items-center gap-2">
          <DownloadIcon className="h-4 w-4" />
          Downloads ({activeCount} active)
        </span>
        <Button variant="ghost" size="icon" className="h-6 w-6" onClick={clearCompleted}>
          <X className="h-4 w-4" />
        </Button>
      </div>
      <ul className="flex-1 overflow-y-auto p-2 flex flex-col gap-2">
        {queue.map((task) => (
          <li key={task.id} className="flex flex-col gap-1 p-2 rounded border bg-background text-sm">
            <div className="flex items-center justify-between gap-2">
              <span className="truncate font-medium flex items-center gap-1.5">
                <FileIcon className="h-3 w-3 text-muted-foreground" />
                {task.inode.name}
              </span>
              <Button variant="ghost" size="icon" className="h-4 w-4 shrink-0" onClick={() => remove(task.id)}>
                <X className="h-3 w-3" />
              </Button>
            </div>
            <div className="flex items-center justify-between text-xs text-muted-foreground">
              <span>{task.status === "error" ? "Failed" : task.status}</span>
              {task.status === "downloading" && <span>{Math.round(task.progress)}%</span>}
            </div>
            {(task.status === "downloading" || task.status === "queued") && (
              <Progress value={task.progress} className="h-1" />
            )}
            {task.status === "error" && (
              <p className="text-[10px] text-destructive leading-tight">{task.error}</p>
            )}
          </li>
        ))}
      </ul>
    </div>
  )
}
