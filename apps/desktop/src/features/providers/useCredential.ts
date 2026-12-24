import { useClient, type CredentialPromptError, type Provider } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";

const REJECTED: Record<CredentialPromptError, string> = {
  doubled_paste: "Khóa bị dán hai lần nên chưa được lưu. Nhập lại một lần.",
  bad_format: "Khóa không đúng dạng của provider này nên chưa được lưu.",
  sign_in_failed: "Đăng nhập chưa xong hoặc bị từ chối. Thử đăng nhập lại.",
  sign_in_missing: "Máy này chưa có Codex CLI. Cài Codex CLI, mở lại Wind Agent rồi đăng nhập.",
  sign_in_start: "Không chạy được Codex CLI. Cập nhật Codex CLI rồi thử lại.",
  sign_in_timeout: "Đã hết thời gian chờ trang đăng nhập. Thử đăng nhập lại.",
  sign_in_busy: "Một trang đăng nhập khác đang mở. Hoàn tất trang đó trước.",
  sign_in_browser: "Không mở được trình duyệt. Kiểm tra trình duyệt mặc định của Windows rồi thử lại.",
  catalog_unavailable: "Đã đăng nhập nhưng chưa đọc được danh sách model. Bấm Cập nhật danh sách ở tab Model.",
};

const KEY = {
  saved: "Đã lưu khóa trên máy này.",
  missing: "Chưa có khóa.",
  short: "Đã lưu",
  ask: "Nhập khóa",
  again: "Đổi khóa",
  forget: "Xóa khóa",
  waiting: "Đang chờ nhập khóa",
};
const ACCOUNT: typeof KEY = {
  saved: "Đã đăng nhập bằng tài khoản ChatGPT.",
  missing: "Chưa đăng nhập.",
  short: "Đã đăng nhập",
  ask: "Đăng nhập",
  again: "Đăng nhập lại",
  forget: "Đăng xuất",
  waiting: "Đang chờ trình duyệt",
};

/**
 * What a provider needs before it can be called. A key is typed into a dialog of the operating system,
 * an account signs in through the browser; neither secret reaches this page.
 */
export function useCredential({ provider_id, auth }: Pick<Provider, "provider_id" | "auth">) {
  const client = useClient();
  const { act, ...state } = useAction();
  return {
    ...state,
    words: auth === "account" ? ACCOUNT : KEY,
    ask: () =>
      void act(async () => {
        const { error_code } = await client.credential.prompt({ provider_id });
        if (error_code) throw new Error(REJECTED[error_code]);
      }),
    forget: () => void act(() => client.credential.delete({ provider_id })),
  };
}
