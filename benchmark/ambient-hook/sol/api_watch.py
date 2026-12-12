"""Script-only dual-listener bridge on OpenAI Sol high."""
import api_profile
import lab

if __name__ == '__main__':
    run = api_profile.configure()
    jobs = list(run.schedule(('watch',),('S2',),2))
    text = 'explicit.zh.txt'
    lab.measure('api-watch',jobs,2,lambda *job: run.one(*job,{'S2':text}),
                [lab.HERE/'api_watch.py',lab.HERE/'PROTOCOL.md',lab.BENCH/text,*api_profile.FILES])
