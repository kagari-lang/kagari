import { copyFile, mkdir } from 'node:fs/promises';
import path from 'node:path';

export const fileIcons = ['kgr-light.svg', 'kgr-dark.svg', 'kbc-light.svg', 'kbc-dark.svg', 'kapp.svg'];

// Both editors resolve icon paths inside their extension's installation directory.
export async function stageFileIcons(destination) {
  const icons = path.join(destination, 'icons');
  await mkdir(icons, { recursive: true });
  for (const file of fileIcons) {
    await copyFile(new URL(`../../assets/icons/${file}`, import.meta.url), path.join(icons, file));
  }
}
