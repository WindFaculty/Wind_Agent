import selection from "../../../../../crates/edge/preview/src/selection.js?raw";
import type { Client } from "@windagent/api-client";
import type { Preview, PreviewRef } from "./preview";

/** The page with the same script as the real preview server, and links that open files of the mock. */
export async function mockPreview(client: Client, { workspace_id, path }: PreviewRef): Promise<Preview> {
  const { content } = await client.file.read({ workspace_id, path });
  const links = `addEventListener("click",(event)=>{const link=event.target.closest?.("a[href]");if(!link)return;event.preventDefault();const url=new URL(link.getAttribute("href"),"http://file/"+${JSON.stringify(path)});if(url.host==="file")parent.postMessage({type:"windagent.ready",path:decodeURIComponent(url.pathname.slice(1))},"*")});`;
  return { srcDoc: `${content}<script>${selection}</script><script>${links}</script>` };
}
