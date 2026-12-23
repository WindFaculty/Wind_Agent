// Types the schema import without asking every consumer for `resolveJsonModule`.
declare module "*/api.v4.json" {
  const schema: unknown;
  export default schema;
}
