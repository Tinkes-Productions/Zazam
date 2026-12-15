using System;
using System.Collections.Generic;
using System.Threading;

namespace Zazam.PayloadCore
{
    /// <summary>
    /// Hands work from the pipe thread to the game's main thread. Unity's API
    /// may only be used from the main thread, so the pipe thread queues each
    /// request and waits while <c>Update</c> calls <see cref="Pump"/>.
    /// </summary>
    public sealed class MainThreadQueue
    {
        private readonly object _lock = new object();
        private readonly Queue<WorkItem> _items = new Queue<WorkItem>();

        /// <summary>
        /// Runs <paramref name="work"/> on the main thread and returns its
        /// result. Waits until the main thread has run it, or throws
        /// <see cref="OperationCanceledException"/> once <paramref name="stopping"/>
        /// returns true. Exceptions from the work are thrown here.
        /// </summary>
        public T Run<T>(Func<T> work, Func<bool> stopping)
        {
            var item = new WorkItem(() => work());
            lock (_lock)
            {
                _items.Enqueue(item);
            }
            while (!item.Done.WaitOne(100))
            {
                if (stopping())
                {
                    item.Cancel();
                    throw new OperationCanceledException("The payload is stopping.");
                }
            }
            item.Done.Dispose();
            if (item.Error != null)
            {
                throw item.Error;
            }
            return (T)item.Result!;
        }

        /// <summary>Runs up to <paramref name="max"/> queued items. Call from the main thread.</summary>
        public void Pump(int max)
        {
            for (int i = 0; i < max; i++)
            {
                WorkItem item;
                lock (_lock)
                {
                    if (_items.Count == 0)
                    {
                        return;
                    }
                    item = _items.Dequeue();
                }
                item.Execute();
            }
        }

        private sealed class WorkItem
        {
            private readonly Func<object?> _work;
            private int _state; // 0 waiting, 1 cancelled, 2 started

            public WorkItem(Func<object?> work)
            {
                _work = work;
            }

            public ManualResetEvent Done { get; } = new ManualResetEvent(false);
            public object? Result { get; private set; }
            public Exception? Error { get; private set; }

            public void Cancel() => Interlocked.CompareExchange(ref _state, 1, 0);

            public void Execute()
            {
                if (Interlocked.CompareExchange(ref _state, 2, 0) != 0)
                {
                    return; // the waiter gave up
                }
                try
                {
                    Result = _work();
                }
                catch (Exception e)
                {
                    Error = e;
                }
                Done.Set();
            }
        }
    }
}
