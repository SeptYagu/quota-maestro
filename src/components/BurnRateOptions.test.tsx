import {cleanup,fireEvent,render} from '@testing-library/react';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {BurnRateOptions} from './BurnRateOptions';
import type {CodexUsage,FiveHourBurnRateAlgorithm} from '../types';
import i18n from '../i18n';

beforeEach(async()=>{await i18n.changeLanguage('en-US');});
afterEach(cleanup);

it.each(['codex','claude','dsh'] as const)('offers the same 5H algorithms for %s',provider=>{
  const patch=vi.fn();const view=render(<BurnRateOptions provider={provider} algorithm="legacy" usage={null} onPatchSettings={patch}/>);
  expect([...view.getByRole('combobox').querySelectorAll('option')].map(option=>option.value)).toEqual(['legacy','weighted','personalized']);
  fireEvent.change(view.getByRole('combobox'),{target:{value:'personalized'}});
  expect(patch).toHaveBeenCalledWith({providerPreferences:{[provider]:{fiveHourBurnRateAlgorithm:'personalized'}}});
});

it('names the algorithm in use only while it differs from the chosen one',()=>{
  const usage={effectiveAlgorithm:'legacy'} as CodexUsage;
  const options=(algorithm:FiveHourBurnRateAlgorithm)=><BurnRateOptions provider="codex" algorithm={algorithm} usage={usage} onPatchSettings={vi.fn()}/>;
  const view=render(options('personalized'));
  expect(view.getByRole('status').textContent).toBe('Using Classic for now');
  view.rerender(options('legacy'));
  expect(view.queryByRole('status')).toBeNull();
});
