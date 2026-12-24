import type { ServiceName, ServiceStatus, SystemEvent } from "@/shared/api";

const NAMES: Record<ServiceName, string> = {
  vm: "Máy ảo",
  code: "Phân tích mã",
  desktop: "Điều khiển màn hình",
  gateway: "Gateway",
};

export function applySystemEvent(services: ServiceStatus[], event: SystemEvent): ServiceStatus[] {
  if (event.type === "status.changed") return event.data.services;
  if (event.type !== "service.changed") return services;
  const at = services.findIndex((service) => service.name === event.data.name);
  return at < 0 ? [...services, event.data] : services.with(at, event.data);
}

/** Services that stopped by themselves. One that is starting or turned off is not in trouble. */
export const troubled = (services: readonly ServiceStatus[]): ServiceStatus[] =>
  services.filter(({ state }) => state === "restarting" || state === "failed");

export const serviceWords = ({ name, state }: ServiceStatus): string =>
  `${NAMES[name]} ${state === "failed" ? "đang lỗi, sẽ tự thử lại" : "đang khởi động lại"}`;
