import { invoke } from "@tauri-apps/api/core";

export interface WindowIdentity {
  label: string;
  allowedCommands: string[];
}

export interface RestrictedProbeResponse {
  status: string;
  callerWindow: string;
  message: string;
}

export interface DiscoveredSkill {
  tool: string;
  scope: string;
  name: string;
  dirName: string;
  description: string | null;
  relativePath: string;
  locator: string;
  skillMdSha256: string;
}

export interface SkillScanExperimentResult {
  authorizedRoot: string;
  relativeSkillsDir: string;
  records: DiscoveredSkill[];
  skippedOutOfBounds: number;
}

export type RootRole = "global" | "project" | "additional";

export interface AuthorizedRoot {
  id: string;
  role: RootRole;
  canonicalKey: string;
  displayPath: string;
  grantEpoch: string;
}

export interface RemoveRootResponse {
  removedRootId: string;
  revision: string;
  purgedBackups: number;
}

export interface CatalogInfo {
  dbPath: string;
  sqliteVersion: string;
  schemaVersion: number;
  revision: string;
  rootCount: number;
  entryCount: number;
}

export function getWindowIdentity(): Promise<WindowIdentity> {
  return invoke<WindowIdentity>("get_window_identity");
}

export function openPanel(): Promise<void> {
  return invoke<void>("open_panel");
}

export function recoverPetWindow(): Promise<void> {
  return invoke<void>("recover_pet_window");
}

export function panelOnlyProbe(): Promise<RestrictedProbeResponse> {
  return invoke<RestrictedProbeResponse>("panel_only_probe");
}

export function runSkillScanExperiment(): Promise<SkillScanExperimentResult> {
  return invoke<SkillScanExperimentResult>("run_skill_scan_experiment");
}

export function listRoots(): Promise<AuthorizedRoot[]> {
  return invoke<AuthorizedRoot[]>("list_roots");
}

export function pickRoot(role: RootRole = "project"): Promise<AuthorizedRoot | null> {
  return invoke<AuthorizedRoot | null>("pick_root", { role });
}

export function removeRoot(rootId: string): Promise<RemoveRootResponse> {
  return invoke<RemoveRootResponse>("remove_root", { rootId });
}

export function getCatalogInfo(): Promise<CatalogInfo> {
  return invoke<CatalogInfo>("get_catalog_info");
}

export interface StartScanRequest {
  rootIds: string[];
  tools?: string[];
  profile?: string;
  hostVersionHints?: Record<string, string>;
}

export interface StartScanResponse {
  jobId: string;
  reused: boolean;
}

export interface CancelScanResponse {
  jobId: string;
  status: string;
}

export interface ScanReport {
  jobId: string;
  status: string;
  counts: Record<string, number>;
  coverage: Array<{
    kind: string;
    scope: string;
    coverage: string;
    foundCount: number | null;
    diagnosticCode?: string;
    note?: string;
  }>;
  diagnostics: Array<{
    kind: string;
    scope: string;
    locator: string;
    code: string;
    message: string;
    retryable: boolean;
  }>;
  revision: string;
}

export interface ActionView {
  actionId: string;
  kind: string;
  surface: string;
  text: string;
  ruleRef: string;
  copyable: boolean;
}

export interface SearchEntriesRequest {
  query: string;
  tools: string[];
  kinds: string[];
  scopeIds: string[];
  tags: string[];
  cursor?: string | null;
  pageSize: number;
}

export interface SearchEntryItem {
  entryId: string;
  sourceId: string;
  rootId: string;
  tool: string;
  kind: string;
  scope: string;
  name: string;
  summary: string;
  locator: string;
  freshness: string;
  tags: string[];
  matchReason: string;
  primaryAction?: ActionView;
}

export interface SearchEntriesResponse {
  items: SearchEntryItem[];
  nextCursor: string | null;
  revision: string;
  revisionReset: boolean;
}

export interface GuideSectionView {
  position: number;
  title: string;
  body: string;
  origin: string;
  reference: string;
}

export interface GuideView {
  entryId: string;
  tool: string;
  scope: string;
  kind: string;
  name: string;
  summary: string;
  locator: string;
  freshness: string;
  sections: GuideSectionView[];
  actions: ActionView[];
  revision: string;
}

export function startScan(request: StartScanRequest): Promise<StartScanResponse> {
  return invoke<StartScanResponse>("start_scan", { request });
}

export function cancelScan(jobId: string): Promise<CancelScanResponse> {
  return invoke<CancelScanResponse>("cancel_scan", { jobId });
}

export function getScanReport(jobId?: string): Promise<ScanReport> {
  return invoke<ScanReport>("get_scan_report", { jobId: jobId ?? null });
}

export function searchEntries(request: SearchEntriesRequest): Promise<SearchEntriesResponse> {
  return invoke<SearchEntriesResponse>("search_entries", { request });
}

export type DisplayMode = "pet" | "ball";

export interface UiSettings {
  displayMode: DisplayMode;
  petPosition?: {
    monitorName: string;
    x: number;
    y: number;
  };
}

export interface CopyActionResponse {
  copied: boolean;
  actionId: string;
  revision: string;
  text: string;
}

export interface EntryView {
  entryId: string;
  sourceId: string;
  rootId: string;
  tool: string;
  scope: string;
  kind: string;
  nativeKey: string;
  locator: string;
  name: string;
  summary: string;
  version: string | null;
  presence: string;
  enabled: string;
  freshness: string;
  tags: Array<{ tag: string; ruleId: string; reason: string }>;
  evidence: Array<{ id: string; origin: string; reference: string }>;
  actions: ActionView[];
  revision: string;
}

export function getEntry(entryId: string): Promise<EntryView> {
  return invoke<EntryView>("get_entry", { entryId });
}

export function getGuide(entryId: string): Promise<GuideView> {
  return invoke<GuideView>("get_guide", { entryId });
}

export function openDetail(entryId: string): Promise<void> {
  return invoke<void>("open_detail", { entryId });
}

export function copyAction(
  actionId: string,
  expectedRevision: string,
): Promise<CopyActionResponse> {
  return invoke<CopyActionResponse>("copy_action", { actionId, expectedRevision });
}

export function getUiSettings(): Promise<UiSettings> {
  return invoke<UiSettings>("get_ui_settings");
}

export function setDisplayMode(mode: DisplayMode): Promise<DisplayMode> {
  return invoke<DisplayMode>("set_display_mode", { mode });
}
