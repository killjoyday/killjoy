export interface PublishArgs {
  zipPath: string;
  publish: boolean;
  status: boolean;
}

export function parseArgs(argv: string[]): PublishArgs;
export function formatStatusOutput(data: Record<string, unknown>, fallbackExtensionId?: string): string;

interface Revision {
  state: string;
  distributionChannels?: { crxVersion: string }[];
}

export function alreadySubmitted(
  status: { publishedItemRevisionStatus?: Revision; submittedItemRevisionStatus?: Revision },
  version: string,
): boolean;
