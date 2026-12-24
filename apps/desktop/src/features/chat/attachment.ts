import type { ContentBlock } from "@/shared/api";

export interface Attachment {
  id: string;
  name: string;
  /** Data URL for the preview. */
  url: string;
  block: ContentBlock;
}

const TYPES = ["image/png", "image/jpeg", "image/webp", "image/gif"];
/** Base64 adds a third, and the whole message has to fit in one frame. */
const MAX_BYTES = 5 * 1024 * 1024;

export async function readImage(file: File): Promise<Attachment> {
  if (!TYPES.includes(file.type)) throw new Error(`${file.name} không phải ảnh PNG, JPEG, WebP hoặc GIF.`);
  if (file.size > MAX_BYTES) throw new Error(`${file.name} lớn hơn 5 MB. Hãy chọn ảnh nhỏ hơn.`);
  const url = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(new Error(`Không đọc được ${file.name}.`));
    reader.readAsDataURL(file);
  });
  const base64 = url.slice(url.indexOf(",") + 1);
  return {
    id: crypto.randomUUID(),
    name: file.name,
    url,
    block: { type: "image", media_type: file.type, alt: file.name, source: { kind: "inline", base64 } },
  };
}
