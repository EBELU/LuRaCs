import { invoke } from '@tauri-apps/api/core';
import type { DocTopicDto } from '../types';

export interface DocsBridge {
  readonly listDocTopics: () => Promise<DocTopicDto[]>;
  readonly getDocMarkdown: (topic: string) => Promise<string>;
  readonly getBibliographyMarkdown: () => Promise<string>;
}

export const tauriDocsBridge: DocsBridge = {
  listDocTopics: () => invoke<DocTopicDto[]>('list_doc_topics'),
  getDocMarkdown: (topic: string) => invoke<string>('get_doc_markdown', { topic }),
  getBibliographyMarkdown: () => invoke<string>('get_bibliography_markdown'),
};
