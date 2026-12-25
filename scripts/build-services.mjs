// Setup script của nextest (.config/nextest.toml): dựng các dịch vụ mà host khởi động từ cạnh nó.
// Chạy bằng Node vì máy chạy test từ kho đóng sẵn không cài Bun.
import { spawnSync } from "node:child_process";

const SERVICES = ["windagent-code-service", "windagent-vm-service", "windagent-desktop-service", "windagent-gateway-service"];

// Kho test của CI đã chứa sẵn các dịch vụ dựng cùng lượt với test.
if (process.env.WINDAGENT_SERVICES_READY !== "1") {
  const { status, error } = spawnSync("cargo", ["build", "--locked", ...SERVICES.flatMap((name) => ["-p", name])], { stdio: "inherit" });
  if (error) throw error;
  process.exitCode = status ?? 1;
}
