import { cleanup, render, renderHook, type RenderOptions } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createElement, isValidElement, type ReactElement, type ReactNode } from "react";
import { MemoryRouter, RouterProvider } from "react-router";
import { AppProviders } from "../app/providers/AppProviders";
import { resetUiState } from "../shared/state/uiStore";

/** Testing-library auto-cleanup (vitest `globals` is on in vite.config.ts). */
afterEach(() => {
  cleanup();
  resetUiState();
  document.documentElement.classList.add("dark");
  document.documentElement.classList.remove("light");
});

export function makeTestQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: { retry: false, staleTime: 0 },
      mutations: { retry: false },
    },
  });
}

export interface RenderWithProvidersOptions extends Omit<RenderOptions, "wrapper"> {
  route?: string;
  client?: QueryClient;
}

export function renderWithProviders(ui: ReactElement, options?: RenderWithProvidersOptions) {
  const client = options?.client ?? makeTestQueryClient();
  const Wrapper = ({ children }: { children: ReactNode }) =>
    createElement(QueryClientProvider, { client }, createElement(MemoryRouter, { initialEntries: [options?.route ?? "/"] }, children));
  return render(ui, { wrapper: Wrapper, ...options });
}

/**
 * Renders a router with the real app providers (query client, toasts,
 * transport/scene invalidation). Accepts either a `Router` instance or a
 * pre-built `<RouterProvider>` element so feature tests can pass either.
 */
export function renderRouter(router: Parameters<typeof RouterProvider>[0]["router"] | ReactElement) {
  const content = isValidElement(router) ? router : createElement(RouterProvider, { router });
  return render(createElement(AppProviders, null, content));
}

export function renderHookWithProviders<T>(callback: () => T, options?: { route?: string }) {
  const client = makeTestQueryClient();
  const Wrapper = ({ children }: { children: ReactNode }) =>
    createElement(QueryClientProvider, { client }, createElement(MemoryRouter, { initialEntries: [options?.route ?? "/"] }, children));
  return renderHook(callback, { wrapper: Wrapper });
}
