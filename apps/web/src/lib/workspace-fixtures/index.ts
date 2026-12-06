/**
 * Barrel export assembling `createWorkspaceFixtures()` from modular fixture slices.
 */
export * from './types.ts';
import type { WorkspaceFixtures } from './types.ts';
import {
  createCeoFixture,
  createCodeFixture,
  createLeftRailFixture,
  createOverviewFixture,
  createSystemFixtures,
} from './shell-fixtures.ts';
import { createQuotaFixture } from './quota-fixtures.ts';
import {
  createHistoryFixture,
  createLiveSessionsFixture,
  createVideoFixture,
} from './history-live-video.ts';

export function createWorkspaceFixtures(): WorkspaceFixtures {
  const system = createSystemFixtures();
  return {
    leftRail: createLeftRailFixture(),
    ceo: createCeoFixture(),
    overview: createOverviewFixture(),
    quota: createQuotaFixture(),
    history: createHistoryFixture(),
    live: createLiveSessionsFixture(),
    video: createVideoFixture(),
    code: createCodeFixture(),
    roles: system.roles,
    cleanup: system.cleanup,
    videoSceneNodes: system.videoSceneNodes,
    codeDiffs: system.codeDiffs,
    modelOptions: ['gpt-5.4', 'gpt-5.4-mini', 'gpt-6.2-astra', 'gpt-6.2-sol', 'gemini-3-pro'],
    effortOptions: ['Low', 'Medium', 'High', 'Max'],
    routeOptions: ['@自动矩阵', '@视频导演', '@代码架构', '@配音子员工'],
    assistantSuggestions: [
      '润色「定稿脚本」开场文案',
      '优化「主成片」节奏与转场',
      '核对 B-Roll 镜头 03 生成状态',
    ],
  };
}
