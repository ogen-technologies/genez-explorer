class ModuleState {
    static #prefix = 'module';
    static label = () => `${this.#prefix}-ready`;
}
export const ready = await Promise.resolve(ModuleState.label());
