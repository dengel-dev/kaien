fetch('/revision.txt').then(async response => {
    const revision = (await response.text()).trim();
    if (!response.ok || !/^[0-9a-f]{40}$/.test(revision)) throw Error();
    document.querySelector('#revision').textContent = revision;
}).catch(() => document.querySelector('#revision').textContent = 'Revision unavailable');
