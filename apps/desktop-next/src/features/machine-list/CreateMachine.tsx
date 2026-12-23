import { useState } from "react";
import { useClient } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { Field, SelectField } from "@/shared/ui/Field";
import css from "./MachineList.module.css";

const options = (values: number[], unit: string): [string, string][] => values.map((value) => [`${value}`, `${value} ${unit}`]);
const CPUS = options([1, 2, 4, 8], "nhân");
const MEMORY = options([2, 4, 8, 16], "GB");
const DISK = options([16, 32, 64, 128], "GB");

export function CreateMachine({ onDone }: { onDone(): void }) {
  const { vm } = useClient();
  const { busy, problem, act } = useAction();
  const [name, setName] = useState("");
  const [cpus, setCpus] = useState("2");
  const [memory, setMemory] = useState("4");
  const [disk, setDisk] = useState("32");
  return (
    <form
      className={css.create}
      onSubmit={async (event) => {
        event.preventDefault();
        const made = await act(() =>
          vm.create({
            name: name.trim(),
            vcpus: Number(cpus),
            memory_mib: Number(memory) * 1024,
            disk_gib: Number(disk),
          }),
        );
        if (!made) return;
        setName("");
        onDone();
      }}
    >
      <Field label="Tên máy">
        <input required value={name} placeholder="Máy ảo 3" onChange={(event) => setName(event.target.value)} />
      </Field>
      <SelectField label="CPU" value={cpus} options={CPUS} onChange={setCpus} />
      <SelectField label="RAM" value={memory} options={MEMORY} onChange={setMemory} />
      <SelectField label="Ổ đĩa" value={disk} options={DISK} onChange={setDisk} />
      {problem && <p role="alert">{problem}</p>}
      <Button type="submit" tone="primary" disabled={busy || name.trim() === ""}>
        Tạo máy ảo
      </Button>
    </form>
  );
}
