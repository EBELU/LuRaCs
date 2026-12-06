import type { DocsBridge } from '../domains/docs';
import { mockEngine } from './state.mock';

export const mockDocsBridge: DocsBridge = {
  listDocTopics: async () => mockEngine.listDocTopics(),
  getDocMarkdown: async (topic) => mockEngine.getDocMarkdown(topic),
  getBibliographyMarkdown: async () => mockEngine.getBibliographyMarkdown(),
};
