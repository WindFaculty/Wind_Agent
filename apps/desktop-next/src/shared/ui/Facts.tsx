import css from "./Facts.module.css";

export type Fact = readonly [name: string, value: string] | false;

/** Names on the left, values on the right. `false` leaves a line out. */
export const Facts = ({ facts }: { facts: readonly Fact[] }) => (
  <dl className={css.facts}>
    {facts
      .filter((fact) => fact !== false)
      .map(([name, value]) => (
        <div key={name}>
          <dt>{name}</dt>
          <dd>{value}</dd>
        </div>
      ))}
  </dl>
);
