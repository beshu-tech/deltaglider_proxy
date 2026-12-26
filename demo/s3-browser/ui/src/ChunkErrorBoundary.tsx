import { Component, type ReactNode } from 'react';
import { clearChunkReloadFlag, confirmMount } from './chunkRecovery';

/** Plain page for an error that reaches the root (a chunk that failed twice): never a blank page. */
export default class ChunkErrorBoundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  state = { failed: false };
  private cancelConfirm = () => {};

  componentDidMount() {
    this.cancelConfirm = confirmMount();
  }

  componentWillUnmount() {
    this.cancelConfirm();
  }

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidCatch(error: unknown) {
    this.cancelConfirm();
    console.error('The page failed to load:', error);
  }

  render() {
    if (!this.state.failed) return this.props.children;
    return (
      <div role="alert" style={{ padding: 48, textAlign: 'center', fontFamily: 'sans-serif' }}>
        <h1 style={{ fontSize: 20 }}>The page did not load</h1>
        <p>A file of this page could not load. Check your connection, then reload.</p>
        <button
          type="button"
          onClick={() => {
            clearChunkReloadFlag();
            window.location.reload();
          }}
        >
          Reload
        </button>
      </div>
    );
  }
}
