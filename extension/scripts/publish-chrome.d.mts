export interface PublishArgs {
  zipPath: string;
  publish: boolean;
  status: boolean;
}

export function parseArgs(argv: string[]): PublishArgs;
export function formatStatusOutput(data: Record<string, unknown>, fallbackExtensionId?: string): string;
