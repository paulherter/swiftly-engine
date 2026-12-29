// First run: the setup token from the server's config folder makes the first admin. The answer is a normal sign-in.
import { thisDevice } from './auth';
import { call } from './core';
import type { LoginResponse } from './types';

export const setupApi = {
  setup: (token: string, username: string, password: string) =>
    call<LoginResponse>('POST', '/setup', { username, password, ...thisDevice() }, { 'x-swiftly-setup-token': token.trim() })
};
