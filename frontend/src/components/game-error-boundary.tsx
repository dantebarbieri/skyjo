import { Component, type ErrorInfo, type ReactNode } from 'react';
import { Button } from '@/components/ui/button';

interface Props {
  children: ReactNode;
  fallbackMessage?: string;
  onReset?: () => void;
}

interface State {
  hasError: boolean;
  error: Error | null;
}

/**
 * Error boundary that catches React render errors and displays a recovery UI
 * instead of a blank screen. Logs error details for debugging.
 */
export class GameErrorBoundary extends Component<Props, State> {
  constructor(props: Props) {
    super(props);
    this.state = { hasError: false, error: null };
  }

  static getDerivedStateFromError(error: Error): State {
    return { hasError: true, error };
  }

  componentDidCatch(error: Error, errorInfo: ErrorInfo) {
    console.error('[GameErrorBoundary] React render error:', error);
    console.error('[GameErrorBoundary] Component stack:', errorInfo.componentStack);
  }

  handleReset = () => {
    this.setState({ hasError: false, error: null });
    this.props.onReset?.();
  };

  render() {
    if (this.state.hasError) {
      return (
        <div className="mx-auto max-w-lg space-y-4 p-4">
          <h1 className="text-4xl sm:text-5xl">Something went wrong</h1>
          <p>{this.props.fallbackMessage ?? 'This page stopped working. Loading it again usually helps, and your game is kept.'}</p>
          {import.meta.env.DEV && this.state.error && (
            <pre className="max-h-40 overflow-auto rounded-md bg-muted p-3 text-sm">{this.state.error.message}</pre>
          )}
          <div className="flex flex-wrap justify-end gap-2">
            <Button size="lg" variant="outline" onClick={this.handleReset}>Try again</Button>
            <Button size="lg" onClick={() => window.location.reload()}>Load the page again</Button>
          </div>
        </div>
      );
    }

    return this.props.children;
  }
}
