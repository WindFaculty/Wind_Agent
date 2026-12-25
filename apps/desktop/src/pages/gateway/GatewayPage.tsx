import { useState } from "react";
import { useCatalog, type Catalog } from "@/entities/catalog";
import { AutoModelPanel } from "@/features/auto-model";
import { CallLog } from "@/features/call-log";
import { Dashboard } from "@/features/gateway-dashboard";
import { ModelList } from "@/features/models";
import { ProviderTable } from "@/features/providers";
import { Button } from "@/shared/ui/Button";
import { Tabs } from "@/shared/ui/Page";
import { Empty, Pane } from "@/shared/ui/Pane";
import css from "./GatewayPage.module.css";

const TABS = [
  ["dashboard", "Dashboard"],
  ["providers", "Provider"],
  ["models", "Model"],
  ["auto", "Auto model"],
  ["log", "Log"],
] as const;
type TabId = (typeof TABS)[number][0];

function Tab({ tab, catalog, open }: { tab: TabId; catalog: Catalog; open(tab: TabId): void }) {
  const [words, setWords] = useState("");
  switch (tab) {
    case "dashboard":
      return <Dashboard catalog={catalog} onProviders={() => open("providers")} onLog={() => open("log")} />;
    case "providers":
      return (
        <ProviderTable
          catalog={catalog}
          onModels={({ name }) => {
            setWords(name);
            open("models");
          }}
        />
      );
    case "models":
      return <ModelList catalog={catalog} words={words} onWords={setWords} />;
    case "auto":
      return <AutoModelPanel catalog={catalog} />;
    case "log":
      return <CallLog catalog={catalog} />;
  }
}

/** Everything about calling models. It serves all projects, so it does not depend on the one that is open. */
export function GatewayPage() {
  const [tab, setTab] = useState<TabId>("dashboard");
  const catalog = useCatalog();
  return (
    <Pane aria-label="Gateway">
      <Tabs label="Phần của Gateway" value={tab} options={TABS} onChange={setTab} />
      {catalog.status === "ready" ? (
        <div className={css.scroll}>
          <div className={css.body}>
            <Tab tab={tab} catalog={catalog.data} open={setTab} />
          </div>
        </div>
      ) : (
        <Empty>
          {catalog.status === "loading" ? (
            "Đang đọc danh sách model."
          ) : (
            <>
              <p role="alert">Không đọc được danh sách model: {catalog.error.message}</p>
              <Button onClick={catalog.retry}>Thử lại</Button>
            </>
          )}
        </Empty>
      )}
    </Pane>
  );
}
