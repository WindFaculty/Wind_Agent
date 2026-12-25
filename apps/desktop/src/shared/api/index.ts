/** The only door to the backend. Nothing else imports `@windagent/api-client`. */
export {
  ApiError,
  applyOrchestrationEvent,
  applySessionEvent,
  createClient,
  devTransport,
  isApiError,
  orchestrationView,
  sessionView,
  tauriTransport,
} from "@windagent/api-client";
export type * from "@windagent/api-client";
export { readBlob, useImage, useInlineImage } from "./blob";
export { ApiProvider, useClient, useSupports } from "./context";
export { openPreview, setPreviewOpener, type Preview } from "./preview";
export { defineLive, useLive, updateLive, type LiveState } from "./live";
