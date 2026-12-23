/** Name of a model for the user; `auto` leaves the choice to the gateway. */
export const modelName = (model: { provider_id: string; model_id: string }): string =>
  model.provider_id === "auto" ? "Tự chọn" : model.model_id;
