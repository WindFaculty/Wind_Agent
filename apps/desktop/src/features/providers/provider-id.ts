/** The host's id for a new provider, made from its name: "Máy chủ Đà Nẵng" gives "may-chu-da-nang". */
export const providerId = (name: string): string =>
  name
    .toLowerCase()
    .replaceAll("đ", "d")
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "");
