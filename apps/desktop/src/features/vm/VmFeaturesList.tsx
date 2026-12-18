import type { VmFeatureName, VmFeatureView } from "./useVmStatus";
import { vmText } from "./vmText";

type FeatureStatus = "active" | "ready" | "unsupported";

function statusOf(feature: VmFeatureView): FeatureStatus {
  if (!feature.supported) return "unsupported";
  return feature.active ? "active" : "ready";
}

const STATUS_LABEL: Record<FeatureStatus, string> = {
  active: vmText.featureStatusActive,
  ready: vmText.featureStatusReady,
  unsupported: vmText.featureStatusUnsupported,
};

function featureLabel(name: VmFeatureName): string {
  return vmText.featureNames[name];
}

/** Danh sách khả năng/giới hạn của máy ảo cho phiên (G6 agent-vm). */
export function VmFeaturesList({ features }: { features?: VmFeatureView[] }) {
  if (!features || features.length === 0) return null;
  return (
    <section className="vm-features" data-testid="vm-features">
      <h5>{vmText.featuresTitle}</h5>
      <ul className="vm-feature-list">
        {features.map((feature) => {
          const status = statusOf(feature);
          return (
            <li
              key={feature.name}
              className={`vm-feature vm-feature-${status}`}
              data-testid={`vm-feature-${feature.name}`}
            >
              <span className="vm-feature-name">{featureLabel(feature.name)}</span>
              <span className={`vm-feature-chip vm-feature-chip-${status}`}>
                {STATUS_LABEL[status]}
              </span>
              {feature.limitation ? (
                <span className="vm-feature-limitation">{feature.limitation}</span>
              ) : null}
            </li>
          );
        })}
      </ul>
    </section>
  );
}
