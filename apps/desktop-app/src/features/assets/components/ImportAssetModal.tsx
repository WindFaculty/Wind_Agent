import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import type { AssetDetail, AssetType } from "../../../shared/types/assets";
import { useDesktopCommand } from "../../../shared/ipc/client";
import { pushToast } from "../../../shared/state/uiStore";
import { Button, Input, Modal, Select } from "../../../shared/ui";
import { ASSET_TYPE_OPTIONS } from "../format";

interface ImportProps {
  open: boolean;
  onClose: () => void;
  onImported: (detail: AssetDetail) => void;
}

/**
 * Imports a file into the global library. The backend resolves the type from
 * the extension when "Auto-detect" is left in place.
 */
export function ImportAssetModal({ open, onClose, onImported }: ImportProps) {
  const client = useQueryClient();
  const importAsset = useDesktopCommand("assets_import");
  const [sourcePath, setSourcePath] = useState("");
  const [type, setType] = useState<AssetType | "auto">("auto");
  const [tagsText, setTagsText] = useState("");

  useEffect(() => {
    if (!open) return;
    setSourcePath("");
    setType("auto");
    setTagsText("");
  }, [open]);

  const submit = () => {
    const tags = tagsText
      .split(",")
      .map((tag) => tag.trim())
      .filter(Boolean);
    importAsset.mutate(
      { query: { sourcePath: sourcePath.trim(), type: type === "auto" ? undefined : type, tags } },
      {
        onSuccess: async (detail) => {
          await client.invalidateQueries({ queryKey: ["assets_list"] });
          pushToast(`Imported "${detail.name}"`, "ok");
          onClose();
          onImported(detail);
        },
        onError: (error) => pushToast(`Import failed — ${error.message}`, "bad"),
      },
    );
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      title="Import asset"
      width={520}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button variant="primary" icon="upload" loading={importAsset.isPending} disabled={!sourcePath.trim()} onClick={submit}>
            Import
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-3.5">
        <Input
          id="import-source"
          label="Source path"
          placeholder={String.raw`D:\code_ca_nhan\some-project\assets\...`}
          value={sourcePath}
          onChange={(event) => setSourcePath(event.target.value)}
          hint="The file is copied into the workspace asset storage; the library keeps its metadata, hash and version."
        />
        <Select
          id="import-type"
          label="Type"
          value={type}
          onChange={(event) => setType(event.target.value as AssetType | "auto")}
          options={[{ label: "Auto-detect from extension", value: "auto" }, ...ASSET_TYPE_OPTIONS.slice(1)]}
        />
        <Input
          id="import-tags"
          label="Tags"
          hint="comma separated, optional"
          value={tagsText}
          onChange={(event) => setTagsText(event.target.value)}
        />
      </div>
    </Modal>
  );
}
