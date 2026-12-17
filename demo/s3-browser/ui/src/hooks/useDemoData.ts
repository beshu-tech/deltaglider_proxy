import { useEffect, useRef, useState } from 'react';
import { makeReleaseZip } from '../makeZip';
import { uploadObject } from '../s3client';

const DEMO_VERSIONS = 5;

const DEMO_TEXT = {
  version: (v: number) => `Uploading version ${v}/${DEMO_VERSIONS}...`,
  done: 'Done!',
  failed: 'Error generating demo data',
};

/** Uploads five release zips that share most bytes, so an empty bucket can show delta compression. `onDone` reloads the listing. */
export function useDemoData(bucket: string, onDone: () => void) {
  const [generating, setGenerating] = useState(false);
  const [progress, setProgress] = useState('');
  const mounted = useRef(true);
  useEffect(() => {
    // StrictMode runs the effect twice: each mount sets it again.
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const generate = async () => {
    setGenerating(true);
    try {
      for (let v = 1; v <= DEMO_VERSIONS; v++) {
        if (!mounted.current) return;
        setProgress(DEMO_TEXT.version(v));
        await uploadObject(`demo-releases/app-v${v}.zip`, makeReleaseZip(v).buffer as ArrayBuffer, { bucket });
      }
      setProgress(DEMO_TEXT.done);
      onDone();
      window.setTimeout(() => {
        if (mounted.current) setProgress('');
      }, 2000);
    } catch (e) {
      if (mounted.current) setProgress(DEMO_TEXT.failed);
      console.error(e);
    } finally {
      if (mounted.current) setGenerating(false);
    }
  };
  return { generating, progress, generate };
}
