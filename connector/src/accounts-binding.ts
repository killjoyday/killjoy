// Service-binding contract with killjoy-accounts (`docs/connector.md`, "By signing in").
// The connector calls `createAgentLink(...)` over the `ACCOUNTS` Workers RPC
// service binding (never over the public HTTP route, which refuses kind: "agent"),
// and fetches the sealed answer via `ACCOUNTS.fetch("/v1/links/{id}/answer")`.

export interface CreateAgentLinkParams {
  id: string;
  key: string;
  client: string;
  sign_key: string;
  enc_key: string;
  app: {
    name: string;
    host: string;
  };
  return_to: string;
}

export interface AccountsService extends Fetcher {
  createAgentLink(params: CreateAgentLinkParams): Promise<{ id: string; expiresAt?: number } | void>;
}
