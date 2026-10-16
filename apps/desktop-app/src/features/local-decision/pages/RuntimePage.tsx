import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useDesktopCommand, useDesktopEvents, useDesktopQuery } from "../../../shared/ipc/client";
import type { LocalRuntimeInfo } from "../../../shared/types/localDecision";
import {
  AsyncBoundary,
  Badge,
  Button,
  Card,
  ErrorPanel,
  Input,
  KV,
  Modal,
  PageHeader,
  ReadingValue,
  Skeleton,
} from "../../../shared/ui";
import { readNum, runtimeStateLabel, runtimeStateTone, since, timestamp } from "../format";

export function RuntimePage() {
  const client = useQueryClient();
  const query = useDesktopQuery("decision_runtime_get", undefined, { refetchIntervalMs: 20_000 });
  const load = useDesktopCommand("decision_runtime_load");
  const unload = useDesktopCommand("decision_runtime_unload");
  const [loadOpen, setLoadOpen] = useState(false);
  const [unloadOpen, setUnloadOpen] = useState(false);
  const [modelPath, setModelPath] = useState("");

  useDesktopEvents(["decision.runtime.updated"], () => {
    void client.invalidateQueries({ queryKey: ["decision_runtime_get"] });
    void client.invalidateQueries({ queryKey: ["decision_status_get"] });
  });

  const onLoad = () => {
    setLoadOpen(false);
    load.mutate({ query: modelPath.trim() ? { modelPath: modelPath.trim() } : undefined });
  };

  const onUnload = () => {
    setUnloadOpen(false);
    unload.mutate(undefined);
  };

  return (
    <>
      <PageHeader
        title="Runtime"
        description="The local inference runtime and the loaded model. The engine is locked to Deem-9B-v1 (Q4_K_M) over llama.cpp; the server process is started outside the app."
      />

      <AsyncBoundary query={query} skeleton={<Skeleton variant="card" count={2} />}>
        {(runtime) => (
          <Card
            title="Local runtime"
            subtitle="Candidate engine and loaded model"
            actions={
              <>
                {runtime.status === "loading" ? <span className="text-[11px] text-info">loading model…</span> : null}
                <Button
                  size="sm"
                  icon="play"
                  onClick={() => setLoadOpen(true)}
                  disabled={runtime.status === "loading" || load.isPending}
                >
                  Load model
                </Button>
                <Button
                  size="sm"
                  variant="danger"
                  icon="stop"
                  onClick={() => setUnloadOpen(true)}
                  disabled={runtime.status !== "ready" && runtime.status !== "error"}
                >
                  Unload model
                </Button>
              </>
            }
          >
            <div className="flex flex-col gap-3">
              <RuntimeNote runtime={runtime} />
              <KV
                rows={[
                  { label: "Runtime", value: runtime.runtime ?? "runtime not selected", mono: true },
                  {
                    label: "Status",
                    value: <Badge tone={runtimeStateTone(runtime.status)} dot>{runtimeStateLabel(runtime.status)}</Badge>,
                  },
                  { label: "Device", value: runtime.device ?? "unknown", mono: true },
                  {
                    label: "VRAM capacity",
                    value: (
                      <ReadingValue
                        value={readNum(runtime.vramMb, "the runtime did not report VRAM capacity")}
                        render={(value) => `${value.toLocaleString()} MB`}
                      />
                    ),
                  },
                  {
                    label: "VRAM used",
                    value: (
                      <ReadingValue
                        value={readNum(runtime.vramUsedMb, "the runtime did not report VRAM usage")}
                        render={(value) => `${value.toLocaleString()} MB`}
                      />
                    ),
                  },
                  {
                    label: "Context window",
                    value: (
                      <ReadingValue
                        value={readNum(runtime.contextWindow, "the runtime did not report a context window")}
                        render={(value) => value.toLocaleString()}
                      />
                    ),
                  },
                  { label: "Loaded model", value: runtime.loadedModel ?? "none" },
                  {
                    label: "Last loaded",
                    value: runtime.lastLoadedAt == null ? "never" : `${timestamp(runtime.lastLoadedAt)} (${since(runtime.lastLoadedAt)})`,
                  },
                  { label: "Message", value: runtime.message ?? "—" },
                ]}
              />
              {load.isError ? (
                <ErrorPanel title="Load failed" message={load.error.message} onRetry={() => load.mutate({})} />
              ) : null}
              {unload.isError ? (
                <ErrorPanel title="Unload failed" message={unload.error.message} onRetry={() => unload.mutate(undefined)} />
              ) : null}
            </div>
          </Card>
        )}
      </AsyncBoundary>

      <Modal
        open={loadOpen}
        onClose={() => setLoadOpen(false)}
        title="Load model"
        footer={
          <>
            <Button onClick={() => setLoadOpen(false)}>Cancel</Button>
            <Button variant="primary" icon="play" loading={load.isPending} onClick={onLoad}>
              Start load
            </Button>
          </>
        }
      >
        <div className="flex flex-col gap-3">
          <p className="text-xs leading-relaxed text-muted">
            The mock runtime transitions through <span className="font-mono">loading</span> to{" "}
            <span className="font-mono">ready</span>. The real runtime reports ready once the
            llama-server process answers.
          </p>
          <Input
            id="runtime-model-path"
            label="Model path"
            hint="Optional — leave empty to load the configured Deem-9B-v1 Q4_K_M."
            placeholder="D:\models\Deem-9B-v1-Q4_K_M.gguf"
            value={modelPath}
            onChange={(event) => setModelPath(event.target.value)}
          />
        </div>
      </Modal>

      <Modal
        open={unloadOpen}
        onClose={() => setUnloadOpen(false)}
        title="Unload model"
        footer={
          <>
            <Button onClick={() => setUnloadOpen(false)}>Cancel</Button>
            <Button variant="danger" icon="stop" loading={unload.isPending} onClick={onUnload}>
              Confirm unload
            </Button>
          </>
        }
      >
        <p className="text-xs leading-relaxed text-muted">
          Unloading the model frees its VRAM; decisions fall back to the main model until a runtime is loaded again.
        </p>
      </Modal>
    </>
  );
}

/**
 * The engine is locked to Deem-9B-v1 (Q4_K_M) over llama.cpp; the page only
 * reports the selected runtime and says which engine that is.
 */
function RuntimeNote({ runtime }: { runtime: LocalRuntimeInfo }) {
  return (
    <div className="rounded-md border border-info/40 bg-info-soft px-3 py-2 text-[11px] leading-relaxed text-text">
      <span className="font-semibold text-info">Runtime locked.</span>{" "}
      The engine is Deem-9B-v1 (Q4_K_M) over llama.cpp; this UI does not pick it.
      Selected runtime: <span className="font-mono">{runtime.runtime ?? "none selected"}</span>.
    </div>
  );
}
