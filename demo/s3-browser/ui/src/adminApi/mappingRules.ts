// === Group Mapping Rules ===
import { adminJson, adminRequest } from './core';
import { ifMatch, type RowRef } from './rowVersion';

export interface MappingRule {
  id: number;
  provider_id: number | null;
  priority: number;
  match_type: string;
  match_field: string;
  match_value: string;
  group_id: number;
  created_at: string;
  /** Moves with every change of the row; a write sends it back (see RowRef). */
  version: string;
}

export interface CreateMappingRuleRequest {
  provider_id?: number | null;
  priority?: number;
  match_type: string;
  match_field?: string;
  match_value: string;
  group_id: number;
}

interface UpdateMappingRuleRequest {
  provider_id?: number | null;
  priority?: number;
  match_type?: string;
  match_field?: string;
  match_value?: string;
  group_id?: number;
}

export async function getMappingRules(): Promise<MappingRule[]> {
  return adminJson('/api/admin/ext-auth/mappings', { context: 'Load group mappings' });
}

export async function createMappingRule(req: CreateMappingRuleRequest): Promise<MappingRule> {
  return adminJson('/api/admin/ext-auth/mappings', {
    method: 'POST',
    body: req,
    context: 'Create group mapping',
  });
}

export async function updateMappingRule(row: RowRef, req: UpdateMappingRuleRequest): Promise<MappingRule> {
  return adminJson(`/api/admin/ext-auth/mappings/${row.id}`, {
    method: 'PUT',
    body: req,
    headers: ifMatch(row),
    context: 'Update group mapping',
  });
}

export async function deleteMappingRule(row: RowRef): Promise<void> {
  await adminRequest(`/api/admin/ext-auth/mappings/${row.id}`, {
    method: 'DELETE',
    headers: ifMatch(row),
    context: 'Delete group mapping',
  });
}

interface MappingPreviewResponse {
  group_ids: number[];
  group_names: string[];
}

export async function previewMapping(email: string): Promise<MappingPreviewResponse> {
  return adminJson('/api/admin/ext-auth/mappings/preview', {
    method: 'POST',
    body: { email },
    context: 'Mapping preview',
  });
}
