import { Empty, Pane } from "@/shared/ui/Pane";

/** Stands in for a page whose methods the API does not have yet. */
export const UpcomingPage = ({ name }: { name: string }) => (
  <Pane aria-label={name}>
    <Empty>Trang {name} chưa nối được vì host này chưa có dữ liệu cho nó.</Empty>
  </Pane>
);
