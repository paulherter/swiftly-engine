// Photos: the list is the normal items route (kind=photo,photo_album,video); the EXIF summary is one call per photo.
import { call } from './core';
import type { PhotoInfo } from './types';

export const photosApi = {
  info: (id: string) => call<PhotoInfo>('GET', `/items/${id}/photo`)
};
