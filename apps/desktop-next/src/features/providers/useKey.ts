import { useClient, type CredentialPromptError, type Provider } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";

const REJECTED: Record<CredentialPromptError, string> = {
  doubled_paste: "Khóa bị dán hai lần nên chưa được lưu. Nhập lại một lần.",
  bad_format: "Khóa không đúng dạng của provider này nên chưa được lưu.",
};

/** The key is typed into a dialog of the operating system and never reaches this page. */
export function useKey({ provider_id }: Pick<Provider, "provider_id">) {
  const client = useClient();
  const { act, ...state } = useAction();
  return {
    ...state,
    ask: () =>
      void act(async () => {
        const { error_code } = await client.credential.prompt({ provider_id });
        if (error_code) throw new Error(REJECTED[error_code]);
      }),
    forget: () => void act(() => client.credential.delete({ provider_id })),
  };
}
