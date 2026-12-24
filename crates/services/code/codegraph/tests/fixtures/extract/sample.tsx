// Mẫu giao diện tiếng Việt.
import { useState } from "react";
import { host } from "../ipc/host";

export interface Props {
  title: string;
}

export function Panel({ title }: Props): JSX.Element {
  const [text, setText] = useState("xin chào");
  const load = async () => {
    const res = await host.call("workspace/info", {});
    setText(res.name);
  };
  return <button onClick={load}>{title}: {text}</button>;
}
