export interface NitpickExtensionActivation {
  readonly lspCommand: string;
  readonly lspArgs: readonly string[];
  readonly commands: readonly string[];
}

export function activateNitpickExtension(): NitpickExtensionActivation {
  return {
    lspCommand: "nitpickd",
    lspArgs: ["--lsp"],
    commands: [
      "nitpick.showFailsafe",
      "nitpick.verifyZ3",
      "nitpick.runDualOpt",
      "nitpick.format",
    ],
  };
}
