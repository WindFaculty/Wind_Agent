import { ArrowRightLeft, Folder, MessageSquareText, MonitorPlay, Network, type LucideIcon } from "lucide-react";
import { useWaitingApprovals } from "@/entities/approval";
import { useNavigation, type PageId } from "@/shared/navigation";
import { Badge } from "@/shared/ui/Button";
import css from "./Shell.module.css";

const ITEMS: readonly (readonly [PageId, string, LucideIcon])[] = [
  ["files", "Thư mục", Folder],
  ["agent", "Agent", MessageSquareText],
  ["manage", "Quản lý", Network],
  ["machines", "Máy ảo", MonitorPlay],
  ["gateway", "Gateway", ArrowRightLeft],
];

export function Rail() {
  const { page, go } = useNavigation();
  const waiting = useWaitingApprovals().length;
  return (
    <nav className={css.rail} aria-label="Trang">
      {ITEMS.map(([id, name, Icon]) => (
        <button key={id} type="button" aria-current={page === id ? "page" : undefined} onClick={() => go(id)}>
          <Icon size={22} strokeWidth={1.7} />
          {name}
          {id === "agent" && waiting > 0 && <Badge count={waiting} />}
        </button>
      ))}
    </nav>
  );
}
