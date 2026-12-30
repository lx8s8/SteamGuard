export type Page = "tokens" | "confirmations" | "market" | "settings";
export type TokenKind = "steam" | "totp" | "hotp";
export interface VaultStatus {
  initialized: boolean;
  locked: boolean;
  tokenCount: number;
  previewEnabled?: boolean;
  biometricEnabled?: boolean;
  previewActive?: boolean;
}
export interface TokenView {
  pinned?: boolean;
  hotpReadOnly?: boolean;
  group?: string | null;
  id: string;
  name: string;
  issuer: string;
  icon?: string | null;
  kind: TokenKind;
  code: string;
  period: number;
  remaining: number;
  steamId?: string;
  accountName?: string;
  loggedIn?: boolean;
  algorithm?: string;
  digits?: number;
  counter?: number;
  hasIdentitySecret?: boolean;
  enrollmentPending?: boolean;
}
export interface ImportPreview {
  previewId: string;
  tokens: { name: string; issuer: string; kind: TokenKind }[];
  duplicates: number;
  groupCount?: number;
  canCommit?: boolean;
  replacementSources?: { index: number; name: string; issuer: string; kind: string; existingId: string | null }[];
  replacementTargets?: { id: string; name: string; issuer: string; kind: string; group: string | null }[];
}
export interface ImportReplacement { sourceIndex: number; targetId: string }
export interface QrImportProgress {
  source: "google" | "otp";
  received: number;
  expected: number;
  missing: number[];
  duplicateCodes: number;
  tokenCount: number;
  complete: boolean;
  preview: ImportPreview | null;
}
export interface LoginResult {
  status: "guard" | "pending" | "authenticated";
  steamId?: string;
  username?: string;
  guards: { confirmationType: number; associatedMessage: string }[];
  pollInterval: number;
  qrUrl?: string;
  message?: string;
  guardSubmitted?: boolean;
}
export interface Confirmation {
  id: string;
  nonce: string;
  kind: number;
  typeName: string;
  headline: string;
  summary: string[];
  creationTime: number;
  icon: string;
}
export interface MarketItem {
  id: string;
  name: string;
  price?: string;
  quantity?: number;
  icon?: string;
  game?: string;
  url?: string;
}
export interface MarketResult {
  items: MarketItem[];
  total?: number;
  walletBalance?: string;
  message?: string;
}

export interface Enrollment {
  id: string;
  phoneHint: string;
  revocationCode: string;
  needsActivation: boolean;
}

export interface NetworkSettings {
  mode: "system" | "direct" | "manual";
  proxyUrl: string;
}
export interface NetworkReport {
  platform: string;
  mode: NetworkSettings["mode"];
  checks: { name: string; ok: boolean; latencyMs: number; error?: string }[];
}

export interface QuickCapabilities {
  supported: boolean;
  biometricAvailable: boolean;
  label: string;
  unavailableReason?: string;
}

export interface BackupEntry {
  name: string;
  createdAt: number;
  size: number;
  daily: boolean;
}
export interface BackupStatus {
  enabled: boolean;
  entries: BackupEntry[];
  error: string | null;
  systemBackup: "ios-system" | "ios-unavailable" | "local";
  directory?: string;
  externalSupported?: boolean;
}
export interface ExternalBackupStatus { supported: boolean; configured: boolean; label: string; error?: string | null }

export interface SyncStatus {
  alias?: string;
  configured: boolean;
  active: boolean;
  busy: boolean;
  endpoint: string;
  username: string;
  libraryId: string;
  dirty: boolean;
  lastSuccess: number;
  error?: string | null;
  conflicts: {
    id: string;
    name: string;
    field: string;
    choices: { id: string; label: string; local: boolean }[];
  }[];
}
export interface SyncCredentials {
  endpoint: string;
  username: string;
  password: string;
}
export type CloudProvider = "google" | "onedrive" | "dropbox";
export interface CloudAvailability { provider: CloudProvider; name: string; configured: boolean; supported: boolean }
export interface CloudAuthorization { pending: boolean; handle: string; endpoint: string; username: string }
export interface CloudStarted { handle: string; flow: "browser" | "manual" | "device" | "complete"; userCode?: string | null; verificationUrl?: string | null }
export interface SyncConnection extends SyncCredentials {
  syncPassword: string;
  mode: "create" | "join";
  libraryId?: string;
  confirmNewLibrary?: boolean;
}

export type DesktopSnapshot = {
  revision: string;
  initialized: boolean;
  locked: boolean;
  preview: boolean;
  previewEnabled: boolean;
  biometricEnabled?: boolean;
  tokens: Pick<
    TokenView,
    | "id"
    | "name"
    | "issuer"
    | "accountName"
    | "group"
    | "icon"
    | "kind"
    | "code"
    | "remaining"
    | "period"
    | "hotpReadOnly"
  >[];
};

export interface TokenParameters {
  issuer?: string;
  algorithm?: string;
  digits?: number;
  period?: number;
  counter?: number;
  pinned?: boolean;
}
export interface ManualTokenInput extends TokenParameters {
  name: string;
  secret: string;
  kind: "totp" | "hotp";
  group?: string;
}
export interface TokenCode { id: string; code: string; remaining: number; period: number }
export interface TrashEntry { id: string; name: string; issuer: string; kind: TokenKind; deletedAt: number }
export interface BackupPreview {
  previewId: string;
  tokens: { id: string; name: string; issuer: string; kind: TokenKind; status: "new" | "update" | "unchanged" | "conflict"; detail?: string }[];
  newCount: number; updateCount: number; unchangedCount: number; conflictCount: number;
}
export interface SyncConnectionInfo { endpoint: string; username: string; libraryId: string; alias?: string; connectionQr: string }

export interface SavedIcon { id: string; label: string; data: string }
export interface RecoveryCode { id: string; code: string; used: boolean }
export interface RecoveryCodeInput { id?: string; code: string; used: boolean }
export interface TokenPrivateDetails { revision: string; notes: string; recoveryCodes: RecoveryCode[] }

export interface DesktopQrCapabilities {
  supported: boolean;
  screenScan: boolean;
  regionCapture: boolean;
  clipboardImage: boolean;
  nativeFilePicker: boolean;
}
export interface CapturedImage {
  name: string;
  mime: string;
  dataBase64: string;
}
export interface CaptureRegionSnapshot {
  dataBase64: string;
  width: number;
  height: number;
}
export interface UpdateInfo {
  currentVersion: string;
  latestVersion: string;
  available: boolean;
  canInstall: boolean;
  notes: string;
}
export interface UpdateProgress {
  phase: "download" | "install";
  downloaded: number;
  total: number | null;
}
