import { EmptyState } from "../shared/ui";

export function NotFoundPage() {
  return (
    <div className="p-8">
      <EmptyState
        icon="alert"
        title="Route not found"
        description="This page does not exist in the Desktop V1 navigation. Use the sidebar."
      />
    </div>
  );
}
